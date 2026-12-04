import QuasarCore
import QuasarPlayerKit
import SwiftUI

/// The launch ladder (#112), rendered as the ladder it is.
///
/// The policy reports a launch as a sequence of named rungs — queued, assigned, starting,
/// signaling, waiting for the first frame — and the macOS shell collapses them into three coarse
/// loader stages because it has a signature orb animation to carry the wait. A phone does not, and
/// a phone user waiting on a cold host has a more pressing question: *is this actually moving?*
/// A ladder answers it. A spinner does not.
///
/// Every rung is derived from `FfiPlaybackPhase`. The shell does not track progress itself, does
/// not time rungs out, and does not infer a rung from anything other than the phase the policy
/// published — so it cannot claim progress the policy has not reported.
struct LaunchJourneyView: View {
    let phase: FfiPlaybackPhase
    /// The server's own free-text detail for the current state, when it sent one. Shown verbatim
    /// under the ladder rather than paraphrased.
    let detail: String?
    let onCancel: () -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: QuasarSpacing.s4) {
            Text("Starting session")
                .font(.quasarDisplay(
                    size: QuasarTypeScale.h3,
                    weight: .semibold,
                    relativeTo: .headline
                ))
                .foregroundStyle(QuasarTheme.textPrimary)

            VStack(alignment: .leading, spacing: QuasarSpacing.s3) {
                ForEach(LaunchRung.allCases) { rung in
                    LaunchRungRow(rung: rung, status: status(of: rung))
                }
            }

            if let detail, !detail.isEmpty {
                Text(detail)
                    .font(.quasarMono(size: QuasarTypeScale.xs))
                    .foregroundStyle(QuasarTheme.textTertiary)
                    .fixedSize(horizontal: false, vertical: true)
            }

            Button("Cancel", action: onCancel)
                .buttonStyle(.bordered)
                .accessibilityHint("Stops waiting for this session to start.")
        }
        .padding(QuasarSpacing.s5)
        .frame(maxWidth: 380)
        .quasarGlass(.strong, cornerRadius: QuasarRadius.feature, elevation: QuasarElevation.lg)
        .accessibilityElement(children: .contain)
        .accessibilityLabel("Starting session")
        .accessibilityValue(Self.spokenSummary(for: phase))
        // The ladder is on screen for as long as a cold host takes, and VoiceOver's cursor is
        // rarely still sitting on it when the next rung lands -- an `accessibilityValue` alone
        // only speaks on the next explicit focus. Announce each rung *change* directly so a
        // screen-reader player waiting elsewhere on the screen still hears progress.
        .onChange(of: LaunchRung(phase: phase)) { oldRung, newRung in
            guard let newRung, newRung != oldRung else { return }
            AccessibilityAnnouncer.post(Self.spokenSummary(for: phase))
        }
    }

    private func status(of rung: LaunchRung) -> LaunchRungRow.Status {
        guard let current = LaunchRung(phase: phase) else {
            // A phase outside the ladder (playing, or any terminal state): every rung is behind
            // us. `PlayView` does not show this view then, but deriving it rather than asserting
            // keeps the two independent.
            return .done
        }
        if rung.rawValue < current.rawValue { return .done }
        if rung == current { return .active }
        return .pending
    }

    /// One line for VoiceOver, so the ladder is not read out as five separate unlabelled rows.
    static func spokenSummary(for phase: FfiPlaybackPhase) -> String {
        guard let rung = LaunchRung(phase: phase) else { return "Working" }
        return "Step \(rung.rawValue + 1) of \(LaunchRung.allCases.count): \(rung.title)"
    }
}

/// The rungs of a launch, in the order the policy climbs them.
///
/// `rawValue` is the ordinal and is what "before/after" compares — so adding a rung means
/// inserting it in the right place here and nowhere else.
enum LaunchRung: Int, CaseIterable, Identifiable {
    case queued
    case assigned
    case starting
    case signaling
    case waitingForFirstFrame

    var id: Int { rawValue }

    /// The rung a phase sits on, or `nil` when the phase is not part of a launch at all.
    init?(phase: FfiPlaybackPhase) {
        switch phase {
        // `launching` is the moment the launch request is in flight — before the server has said
        // anything. It shares the first rung with `queued` rather than getting one of its own,
        // because from the player's side they are the same wait.
        case .launching, .queued: self = .queued
        case .assigned: self = .assigned
        case .starting: self = .starting
        case .connecting, .signaling: self = .signaling
        case .waitingForFirstFrame: self = .waitingForFirstFrame
        default: return nil
        }
    }

    var title: String {
        switch self {
        case .queued: "Queued"
        case .assigned: "Host assigned"
        case .starting: "Starting the app"
        case .signaling: "Negotiating the stream"
        case .waitingForFirstFrame: "Waiting for the first frame"
        }
    }

    /// What the player is actually waiting on, in their terms rather than the protocol's.
    var detail: String {
        switch self {
        case .queued: "Waiting for the control plane to admit this session."
        case .assigned: "A host has taken the session and is preparing it."
        case .starting: "The host is launching the app."
        case .signaling: "Exchanging connection details with the host."
        case .waitingForFirstFrame: "Connected. The first video frame has not arrived yet."
        }
    }
}

private struct LaunchRungRow: View {
    enum Status {
        case done
        case active
        case pending
    }

    let rung: LaunchRung
    let status: Status
    // NCR-16 review #159: Increase Contrast support for the .pending textQuaternary states below.
    @Environment(\.colorSchemeContrast) private var colorSchemeContrast

    var body: some View {
        HStack(alignment: .top, spacing: QuasarSpacing.s3) {
            marker
                .frame(width: 20, height: 20)
            VStack(alignment: .leading, spacing: 1) {
                Text(rung.title)
                    .font(.quasarUI(
                        size: QuasarTypeScale.sm,
                        weight: status == .active ? .semibold : .regular,
                        relativeTo: .callout
                    ))
                    .foregroundStyle(titleColor)
                // Only the rung being worked on explains itself. Five explanations at once is a
                // wall of text nobody reads while waiting.
                if status == .active {
                    Text(rung.detail)
                        .font(.quasarUI(size: QuasarTypeScale.xs, relativeTo: .caption))
                        .foregroundStyle(QuasarTheme.textTertiary)
                        .fixedSize(horizontal: false, vertical: true)
                }
            }
            Spacer(minLength: 0)
        }
        .accessibilityElement(children: .combine)
        .accessibilityLabel(rung.title)
        .accessibilityValue(accessibilityStatus)
    }

    @ViewBuilder
    private var marker: some View {
        switch status {
        case .done:
            Image(systemName: "checkmark.circle.fill")
                .foregroundStyle(QuasarTheme.State.success.base)
        case .active:
            ProgressView()
                .controlSize(.small)
                .tint(QuasarTheme.Accent.base)
        case .pending:
            Image(systemName: "circle")
                .foregroundStyle(QuasarIncreaseContrast.resolvedTextQuaternary(for: colorSchemeContrast))
        }
    }

    private var titleColor: Color {
        switch status {
        case .done: QuasarTheme.textSecondary
        case .active: QuasarTheme.textPrimary
        case .pending: QuasarIncreaseContrast.resolvedTextQuaternary(for: colorSchemeContrast)
        }
    }

    private var accessibilityStatus: String {
        switch status {
        case .done: "done"
        case .active: "in progress"
        case .pending: "not started"
        }
    }
}
