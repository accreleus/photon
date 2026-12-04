import SwiftUI
import QuasarPlayerKit

/// The launch loader's four-step progress rail (web parity: `GlyphRail.tsx` +
/// `SessionLoader.css`'s `.sl-rail`/`.sl-step`/`.sl-link`). Painted from one `LoaderPhase.derive`
/// result, like the mock: the headline word (`SessionLoaderView`) and this rail read the same
/// step index, so they can never disagree about where the handshake is.
///
/// Descope, called out in the PR body: the mock draws each glyph as a bespoke inline SVG whose
/// individual sub-paths animate independently while active (`.arc`/`.shackle`/`.play`/`.key`,
/// staggered by ~150ms per part). This port uses SF Symbols for the four glyphs and pulses the
/// whole glyph together instead of hand-tracing four new vector shapes and per-part timing --
/// same status semantics (pending/active/done) and the same success-ring "done" treatment, one
/// visible simplification on the active glyph's own micro-motion.
struct GlyphRail: View {
    /// One status per `LoaderPhase.Step`, in `Step` order -- exactly `LoaderPhase.Derived
    /// .statuses`. Padded/truncated defensively rather than force-unwrapped: a mismatched count
    /// (there should never be one) degrades to "pending" instead of crashing the loader.
    let statuses: [LoaderPhase.StepStatus]
    let reduceMotion: Bool

    private func status(at index: Int) -> LoaderPhase.StepStatus {
        statuses.indices.contains(index) ? statuses[index] : .pending
    }

    var body: some View {
        HStack(spacing: QuasarSpacing.s2) {
            ForEach(LoaderPhase.Step.allCases, id: \.self) { step in
                if step.rawValue > 0 {
                    connector(precedingStatus: status(at: step.rawValue - 1))
                }
                stepGlyph(step: step, status: status(at: step.rawValue))
            }
        }
        .frame(maxWidth: 448) // `.sl-rail { width: min(28rem, 100%) }`
        .accessibilityElement(children: .contain)
        .accessibilityLabel("Connection progress")
    }

    private func stepGlyph(step: LoaderPhase.Step, status: LoaderPhase.StepStatus) -> some View {
        let isActive = status == .active
        let isDone = status == .done
        return ZStack {
            Circle()
                .fill(isDone ? QuasarTheme.State.success.background : Color.clear)
                .overlay(Circle().stroke(isDone ? QuasarTheme.State.success.line : .clear, lineWidth: 1))
            GlyphPulse(isActive: isActive && !reduceMotion) { intensity in
                symbol(for: step)
                    .opacity(intensity)
            }
            .foregroundStyle(color(for: status))
        }
        .frame(width: 49.6, height: 49.6) // `.sl-step { width/height: 3.1rem }`
        .opacity(status == .pending ? 0.38 : 1)
        .quasarAnimation(.easeInOut(duration: 0.15), reduceMotion: reduceMotion, value: status)
        .accessibilityLabel(step.accessibilityLabel)
        .accessibilityAddTraits(isActive ? .isSelected : [])
    }

    private func connector(precedingStatus: LoaderPhase.StepStatus) -> some View {
        ZStack(alignment: .leading) {
            Rectangle().fill(QuasarTheme.Ink.surfaceActive)
            if precedingStatus == .done {
                Rectangle().fill(QuasarTheme.State.success.line)
            }
            if precedingStatus == .active && !reduceMotion {
                LinkScan()
            }
        }
        .frame(height: 1)
        .frame(minWidth: 12, maxWidth: .infinity)
        .clipped()
    }

    private func color(for status: LoaderPhase.StepStatus) -> Color {
        switch status {
        case .pending: return QuasarTheme.textTertiary
        case .active: return QuasarTheme.Accent.base
        case .done: return QuasarTheme.State.success.base
        }
    }

    private func symbol(for step: LoaderPhase.Step) -> some View {
        let name: String
        switch step {
        case .connection: name = "network"
        case .securePath: name = "lock.fill"
        case .videoChannel: name = "play.circle.fill"
        case .inputCapture: name = "gamecontroller.fill"
        }
        return Image(systemName: name)
            .resizable()
            .scaledToFit()
            .frame(width: 22, height: 22)
    }
}

/// `sl-link-scan`: a gradient sweep across a connector while its preceding step is active.
private struct LinkScan: View {
    var body: some View {
        TimelineView(.animation) { context in
            let t = (context.date.timeIntervalSinceReferenceDate / 1.25).truncatingRemainder(dividingBy: 1)
            GeometryReader { geo in
                LinearGradient(
                    colors: [.clear, QuasarTheme.Accent.base, .clear],
                    startPoint: .leading, endPoint: .trailing
                )
                .frame(width: geo.size.width)
                .offset(x: CGFloat(t * 2 - 1) * geo.size.width)
            }
        }
    }
}

/// Shared pulse for a glyph's active-only state (web's `sl-wave`/`sl-press` keyframes: opacity
/// 0.22 -> 1 -> 0.22 on a ~1.5s triangle wave). One pulse per glyph rather than per sub-path --
/// see this file's header comment.
private struct GlyphPulse<Content: View>: View {
    let isActive: Bool
    var periodSeconds: Double = 1.5
    var minOpacity: Double = 0.3
    @ViewBuilder var content: (Double) -> Content

    var body: some View {
        if isActive {
            TimelineView(.animation) { context in
                let t = (context.date.timeIntervalSinceReferenceDate / periodSeconds)
                    .truncatingRemainder(dividingBy: 1)
                let triangle = t < 0.5 ? t * 2 : (1 - t) * 2
                content(minOpacity + (1 - minOpacity) * triangle)
            }
        } else {
            content(1)
        }
    }
}
