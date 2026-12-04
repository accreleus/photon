import SwiftUI
import QuasarCore
import QuasarPlayerKit

/// The session HUD overlay: what the policy publishes about the running stream, and nothing it
/// does not.
///
/// The engine's cadence percentiles reached Swift through the legacy `MediaSession` object, which
/// went away with the migration onto `FfiPlayer` (SH-03). They now come back through the policy
/// itself: `Player` reduces the engine's metric stream over a bounded window and publishes it as
/// `FfiStreamHealth` on the session (#101).
///
/// **Absence is rendered as absence.** Every measured field is optional, and a missing one means
/// something specific — the sender never negotiated `abs-capture-time`, or nothing has been
/// scanned out, or the jitter buffer has not emitted a packet. Those render as "—", never as a
/// zero that would read as a measured value. Where a number's provenance changes what it means,
/// the source is shown beside it.
///
/// Rows are grouped by the contributor each number indicts (story 40), because that is what makes
/// the HUD diagnostic: a high present p95 with a healthy decode time and a collapsing jitter
/// buffer is a network problem, and the same p95 with a saturated decode time is not.
struct LatencyHUD: View {
    let state: FfiPlayerState
    var horizontal = false

    private var session: FfiActiveSession? { state.session }
    private var health: FfiStreamHealth? { session?.streamHealth }

    var body: some View {
        let layout = horizontal
            ? AnyLayout(HStackLayout(alignment: .top, spacing: 12))
            : AnyLayout(VStackLayout(alignment: .leading, spacing: 12))
        layout {
            if let session {
                section("Session") {
                    row("phase", phaseLabel(session.phase))
                    row("server", session.serverState ?? "—")
                    if let detail = session.stateDetail {
                        row("detail", detail)
                    }
                    if let stream = session.stream {
                        row("dims", "\(stream.width)×\(stream.height)")
                        row("fps", "\(stream.fps)")
                        row("bitrate", "\(stream.bitrateKbps) kbps")
                        row("codec", codecLabel(stream.codec))
                        row("mic", stream.microphoneGranted ? "on" : "off")
                    }
                    if session.reconnectAttempt > 0 {
                        row("recovery", "attempt \(session.reconnectAttempt)")
                    }
                }

                if let health, health.measured {
                    healthSections(health)
                } else {
                    section("Stream") {
                        Text("Measuring…")
                            .font(.quasarMono(size: 12))
                            .foregroundStyle(.secondary)
                    }
                }
            } else {
                Text("Waiting for session…")
                    .font(.caption2).foregroundStyle(.secondary)
            }
        }

        .foregroundStyle(QuasarTheme.textPrimary)
        .clipShape(RoundedRectangle(cornerRadius: QuasarRadius.sm))
        .frame(maxWidth: .infinity, alignment: .topLeading)
    }

    // MARK: - contributors

    @ViewBuilder
    private func healthSections(_ health: FfiStreamHealth) -> some View {
        if let classification = health.health {
            section("Health") {
                row("class", healthLabel(classification))
                if let reason = health.healthReason {
                    row("why", reason)
                }
            }
        }

        // Server: capture-to-scanout, only when the sender stamped the RTP extension.
        section("Server") {
            if let g2g = health.glassToGlassMs {
                row("g2g p50", ms(g2g.p50))
                row("g2g p95", ms(g2g.p95))
            } else {
                row("g2g", "—", note: "no abs-capture-time")
            }
        }

        section("Network") {
            row("jitter target", optionalMs(health.jitterTargetMs))
            // The buffer has no held depth until it has emitted a packet; 0 would read as
            // collapsed rather than as unknown.
            row("jitter held", optionalMs(health.jitterHeldMs), note: health.jitterHeldMs == nil ? "not reported" : nil)
            row("lost", health.packetsLost.map { "\($0)" } ?? "—")
            row("nack", health.nackCount.map { "\($0)" } ?? "—")
        }

        section("Decode") {
            if let decode = health.decodeMs {
                row("p50", ms(decode.p50))
                row("p95", ms(decode.p95))
            } else {
                row("decode", "—")
            }
            row(
                "first frame",
                optionalMs(health.firstFrameMs),
                note: health.firstFrameSource.map(seriesLabel)
            )
        }

        section("Presentation") {
            if let present = health.presentIntervalMs {
                row("p50", ms(present.p50), note: health.presentSource.map(seriesLabel))
                row("p95", ms(present.p95))
            } else {
                row("interval", "—")
            }
            row("σ", optionalMs(health.presentSigmaMs))
            row("frame age p95", optionalMs(health.frameAgeP95Ms))
            row("stale drops", "\(health.staleDrops)")
            if let freezes = health.freezeCount {
                row("freezes", "\(freezes)")
            }
            // 0 is the native zero-copy path; anything above it means frames took the software
            // fallback, which is exactly the thing the zero-copy gate is about.
            row("cpu copies/frame", health.cpuCopiesPerFrame.map { String(format: "%.1f", $0) } ?? "—")
        }

        section("Audio") {
            row("queue p50", optionalMs(health.audioQueueDepthP50Ms))
            row("underruns", health.audioUnderruns.map { "\($0)" } ?? "—")
        }

        section("Input") {
            // The engine measures its own `input.md` ping/pong over the input DataChannel, so this
            // row is live without the shell dispatching anything. A shell-observed round trip is
            // the fallback for engines that cannot self-measure, and reads high by however long
            // the shell took to notice — hence the source label rather than a bare number.
            row(
                "rtt p50",
                optionalMs(health.inputRttP50Ms),
                note: health.inputRttSource.map(rttSourceLabel)
            )
            if let last = state.roundTripMs {
                row("rtt last", ms(last), note: "shell")
            }
        }
    }

    // MARK: - building blocks

    @ViewBuilder
    private func section<Content: View>(
        _ title: String,
        @ViewBuilder _ content: () -> Content
    ) -> some View {
        VStack(alignment: .leading, spacing: 2) {
            Text(title)
                .font(.caption).bold()
                .foregroundStyle(QuasarTheme.textPrimary)
                .accessibilityAddTraits(.isHeader)
            if horizontal {
                ScrollView(.vertical) {
                    VStack(alignment: .leading, spacing: 2) { content() }
                        .font(.quasarMono(size: 12))
                }.frame(height: 56)
            } else {
                content().font(.quasarMono(size: 12))
            }
        }
        .padding(8)
        .frame(width: horizontal ? 280 : nil, alignment: .topLeading)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(QuasarTheme.Ink.ink0.opacity(0.75), in: RoundedRectangle(cornerRadius: 6))
        // Rows stay individually focusable; the container name says which contributor a row
        // belongs to, which is the whole point of grouping them (story 40).
        .accessibilityElement(children: .contain)
        .accessibilityLabel(title)
    }

    /// One HUD row.
    ///
    /// The row is a single accessibility element carrying the whole reading — VoiceOver otherwise
    /// walks the key, the source note and the value as three unrelated fragments, so "p50",
    /// "scanout" and "16.6 ms" arrive with nothing tying them together and the numbers become
    /// unreadable in exactly the situation the HUD exists for. `accessibilityLabel` spells the key
    /// out (the visual labels are abbreviations and symbols — "σ", "g2g", "rtt"), and the value
    /// keeps its source note, because a reading without its provenance is the thing this HUD
    /// deliberately never shows.
    private func row(_ key: String, _ value: String, note: String? = nil) -> some View {
        HStack(spacing: 4) {
            Text(key).foregroundStyle(.secondary)
            Spacer(minLength: 4)
            if let note {
                Text(note)
                    .font(.quasarMono(size: 12))
                    .foregroundStyle(.secondary)
            }
            Text(value).bold()
        }
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(Self.spokenKey(key))
        .accessibilityValue(note.map { "\(value), \($0)" } ?? value)
    }

    /// Expand an abbreviated row key into something worth hearing.
    ///
    /// Kept as a lookup rather than baked into the visible labels: the HUD is a dense monospace
    /// overlay where "σ" earns its place, and "standard deviation" does not fit.
    private static func spokenKey(_ key: String) -> String {
        switch key {
        case "σ": return "present interval standard deviation"
        case "g2g": return "glass to glass"
        case "g2g p50": return "glass to glass p50"
        case "g2g p95": return "glass to glass p95"
        case "rtt p50": return "input round trip p50"
        case "rtt last": return "input round trip, most recent"
        case "lost": return "packets lost"
        case "nack": return "NACKs sent"
        case "jitter target": return "jitter buffer target depth"
        case "jitter held": return "jitter buffer held depth"
        case "frame age p95": return "frame age p95"
        case "stale drops": return "stale frame drops"
        case "cpu copies/frame": return "full frame CPU copies per frame"
        case "queue p50": return "audio queue depth p50"
        case "dims": return "dimensions"
        case "mic": return "microphone"
        case "why": return "health reason"
        default: return key
        }
    }

    private func ms(_ value: Double) -> String {
        String(format: "%.1f ms", value)
    }

    private func optionalMs(_ value: Double?) -> String {
        value.map(ms) ?? "—"
    }

    private func rttSourceLabel(_ source: FfiRttSource) -> String {
        switch source {
        case .engine: return "engine"
        case .shell: return "shell"
        }
    }

    private func seriesLabel(_ series: FfiPresentSeries) -> String {
        switch series {
        case .scanout: return "scanout"
        case .submitFallback: return "submit-fallback"
        }
    }

    private func healthLabel(_ health: FfiClientHealth) -> String {
        switch health {
        case .smooth: return "smooth"
        case .decodeDegrading: return "decode degrading"
        case .presentationDegrading: return "presentation degrading"
        case .backgroundedOrHidden: return "backgrounded"
        case .clientUnsupported: return "unsupported"
        }
    }

    private func codecLabel(_ codec: FfiCodec?) -> String {
        switch codec {
        case .h264: return "H.264"
        case .h265: return "H.265"
        case .av1: return "AV1"
        case nil: return "—"
        }
    }

    private func phaseLabel(_ phase: FfiPlaybackPhase) -> String {
        switch phase {
        case .launching: return "launching"
        case .queued: return "queued"
        case .assigned: return "assigned"
        case .starting: return "starting"
        case .connecting: return "connecting"
        case .signaling: return "signaling"
        case .waitingForFirstFrame: return "waiting for first frame"
        case .playing: return "playing"
        case .reconnecting: return "reconnecting"
        case .reattaching: return "reattaching"
        case .hostLost: return "host lost"
        case .failover: return "failover"
        case .swapping: return "swapping"
        case .stopping: return "stopping"
        case .stopped: return "stopped"
        case .failed: return "failed"
        case .rejected: return "rejected"
        case .takenOver: return "taken over"
        }
    }
}
