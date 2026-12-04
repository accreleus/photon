import SwiftUI
import QuasarCore
import QuasarPlayerKit

/// The Performance tab's Simple view (UI-parity gap report §1.6 / item 5): 4 headline cards —
/// fps / latency / bitrate / jitter — each with a 44-sample rolling sparkline, mirroring web's
/// `.stat-cards`/`.stat-card`. This is the *default*, most-glanceable view; `SessionShelf`'s
/// Performance tab offers a Simple/Detailed toggle where Detailed stays `LatencyHUD`'s existing
/// dense list unchanged.
///
/// Sample provenance (all derived from data `FfiStreamHealth` already carries — no core change):
///   - **fps**: `HudMetrics.derivedFps(presentIntervalP50Ms:)`, an approximation — see that
///     function's doc comment and the gap report's NEEDS CORE section.
///   - **latency**: `input_rtt_p50_ms` (the input-channel round trip the engine self-measures) —
///     web's `rttMs` is the *video* PeerConnection's stats-reported RTT, which Photon's core does
///     not currently surface (gap report NEEDS CORE: "Round-trip time as a shown stat ... matches
///     web's rttMs"); this is the closest existing signal, not the same measurement.
///   - **bitrate**: no live measured throughput exists in `FfiStreamHealth` (gap report NEEDS
///     CORE: "Live bitrate"), so the card shows the session's *configured* encode bitrate
///     (`FfiStreamDescription.bitrate_kbps`) and labels it "configured" rather than implying a
///     live reading.
///   - **jitter**: `jitter_held_ms`, the jitter buffer's held depth.
struct PerformanceSparklineCards: View {
    let state: FfiPlayerState
    var horizontalCardWidth: CGFloat?

    @State private var fpsHistory = HudMetrics.RingBuffer(capacity: sampleCount)
    @State private var latencyHistory = HudMetrics.RingBuffer(capacity: sampleCount)
    @State private var jitterHistory = HudMetrics.RingBuffer(capacity: sampleCount)

    static let sampleCount = 44

    private var health: FfiStreamHealth? { state.session?.streamHealth }
    private var configuredBitrateKbps: UInt32? { state.session?.stream?.bitrateKbps }

    var body: some View {
        let layout = horizontalCardWidth != nil
            ? AnyLayout(HStackLayout(alignment: .top, spacing: 8))
            : AnyLayout(VStackLayout(alignment: .leading, spacing: 8))
        layout {
            card(
                label: "FPS",
                value: HudMetrics.formatted(HudMetrics.derivedFps(presentIntervalP50Ms: health?.presentIntervalMs?.p50), decimals: 0),
                unit: "fps",
                accent: QuasarTheme.State.success.text,
                history: fpsHistory
            )
            card(
                label: "Latency",
                value: HudMetrics.formatted(health?.inputRttP50Ms, decimals: 0),
                unit: "ms",
                accent: QuasarTheme.State.info.text,
                history: latencyHistory
            )
            card(
                label: "Bitrate",
                value: configuredBitrateKbps.map { String(format: "%.1f", Double($0) / 1000) } ?? "—",
                unit: "Mb/s",
                note: "configured",
                accent: QuasarTheme.textSecondary,
                history: nil
            )
            card(
                label: "Jitter",
                value: HudMetrics.formatted(health?.jitterHeldMs, decimals: 1),
                unit: "ms",
                accent: QuasarTheme.State.warning.text,
                history: jitterHistory
            )
        }
        // A new health sample lands on every `state` revision; append to each ring buffer once,
        // here, rather than recomputing inside `card(...)`'s body on every SwiftUI re-evaluation.
        .onChange(of: state.revision) { _ in recordSample() }
        .onAppear { recordSample() }
    }

    private func recordSample() {
        fpsHistory.append(HudMetrics.derivedFps(presentIntervalP50Ms: health?.presentIntervalMs?.p50))
        latencyHistory.append(health?.inputRttP50Ms)
        jitterHistory.append(health?.jitterHeldMs)
    }

    private func card(label: String, value: String, unit: String, note: String? = nil, accent: Color, history: HudMetrics.RingBuffer?) -> some View {
        VStack(alignment: .leading, spacing: 4) {
            HStack(alignment: .firstTextBaseline, spacing: 4) {
                Text(label.uppercased())
                    .font(.quasarUI(size: 12, weight: .bold, relativeTo: .caption2))
                    .tracking(1)
                if let note { Text(note).font(.caption2) }
            }.foregroundStyle(.secondary)
            HStack(alignment: .firstTextBaseline, spacing: 3) {
                Text(value)
                    .font(.quasarMono(size: QuasarTypeScale.h3, weight: .semibold, relativeTo: .title3))
                    .foregroundStyle(accent)
                Text(unit)
                    .font(.quasarUI(size: 12, relativeTo: .caption2))
                    .foregroundStyle(.secondary)
            }
            if let history {
                Sparkline(samples: history.samples, tint: accent)
                    .frame(height: horizontalCardWidth != nil ? 20 : 38)
            } else {
                // The bitrate card has no rolling history (a single configured value never
                // changes mid-session) — an empty spacer keeps all 4 cards the same height rather
                // than the grid reflowing around one shorter card.
                Color.clear.frame(height: horizontalCardWidth != nil ? 20 : 38)
            }
        }
        .padding(.horizontal, QuasarSpacing.s3)
        .padding(.top, 9)
        .padding(.bottom, 6)
        .frame(width: horizontalCardWidth, height: horizontalCardWidth != nil ? 88 : 120, alignment: .topLeading)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(RoundedRectangle(cornerRadius: QuasarRadius.control).fill(QuasarTheme.Ink.surfaceRaised))
        .overlay(RoundedRectangle(cornerRadius: QuasarRadius.control).stroke(QuasarTheme.Line.hairline, lineWidth: 1))
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(label)
        .accessibilityValue("\(value) \(unit)\(note.map { ", " + $0 } ?? "")")
    }
}

/// A minimal rolling-line sparkline: the line itself plus a filled area under it at low opacity,
/// matching web's `.stat-card svg` (`viewBox 0 0 100 30`, filled area at 13% opacity). Draws
/// through `nil` gaps (breaks the line, does not interpolate across missing samples) rather than
/// treating an unmeasured stretch as `0`.
struct Sparkline: View {
    let samples: [Double?]
    let tint: Color

    var body: some View {
        Canvas { context, size in
            let present = samples.compactMap { $0 }
            guard present.count > 1, let minV = present.min(), let maxV = present.max() else { return }
            let range = max(maxV - minV, 0.0001)
            let stepX = samples.count > 1 ? size.width / CGFloat(samples.count - 1) : size.width

            func point(_ index: Int, _ value: Double) -> CGPoint {
                let normalized = (value - minV) / range
                let y = size.height - CGFloat(normalized) * size.height
                return CGPoint(x: CGFloat(index) * stepX, y: y)
            }

            var line = Path()
            var fill = Path()
            var started = false
            var lastPoint: CGPoint?

            for (index, sample) in samples.enumerated() {
                guard let sample else {
                    started = false
                    lastPoint = nil
                    continue
                }
                let p = point(index, sample)
                if !started {
                    line.move(to: p)
                    fill.move(to: CGPoint(x: p.x, y: size.height))
                    fill.addLine(to: p)
                    started = true
                } else {
                    line.addLine(to: p)
                    fill.addLine(to: p)
                }
                lastPoint = p
            }
            if let lastPoint {
                fill.addLine(to: CGPoint(x: lastPoint.x, y: size.height))
                fill.closeSubpath()
            }

            context.fill(fill, with: .color(tint.opacity(0.13)))
            context.stroke(line, with: .color(tint), lineWidth: 1.5)
        }
        .accessibilityHidden(true) // decorative trend; the card's value/label carry the reading
    }
}
