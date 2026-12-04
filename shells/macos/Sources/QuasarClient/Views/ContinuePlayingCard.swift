import QuasarCore
import SwiftUI
import QuasarPlayerKit

/// One resumable session on the library's "Continue playing" rail (NCR-12 item 1): app name,
/// elapsed/started time, host, and Resume/End actions. Data comes from
/// `ResumableSessionPresentation.from` (pure, self-tested); this view only renders it.
struct ContinuePlayingCard: View {
    let appName: String
    let presentation: ResumableSessionPresentation
    let onResume: () -> Void
    let onEnd: () -> Void

    // Ending a resumable session the player is not attached to reattaches first (a takeover,
    // displacing whatever client is actually running it) and only then stops -- so this needs an
    // are-you-sure before it fires, not just a destructive button style (NCR-12 review item 2).
    @State private var showEndConfirmation = false

    var body: some View {
        VStack(alignment: .leading, spacing: QuasarSpacing.s2) {
            HStack(spacing: 6) {
                Circle()
                    .fill(QuasarTheme.State.success.base)
                    .frame(width: 6, height: 6)
                Text("LIVE")
                    .font(.quasarUI(size: QuasarTypeScale.xs, weight: .bold, relativeTo: .caption2))
                    .tracking(1.1)
                    .foregroundStyle(QuasarTheme.State.success.text)
            }
            Text(appName)
                .font(.quasarUI(size: QuasarTypeScale.base, weight: .semibold, relativeTo: .headline))
                .foregroundStyle(QuasarTheme.textPrimary)
                .lineLimit(1)
            VStack(alignment: .leading, spacing: 2) {
                if let elapsedText = presentation.elapsedText {
                    Text(elapsedText)
                        .font(.quasarUI(size: QuasarTypeScale.xs, relativeTo: .caption))
                        .foregroundStyle(QuasarTheme.textSecondary)
                }
                if let hostLabel = presentation.hostLabel {
                    Text(hostLabel)
                        .font(.quasarMono(size: QuasarTypeScale.xs, relativeTo: .caption2))
                        .foregroundStyle(QuasarTheme.textTertiary)
                }
            }
            VStack(alignment: .leading, spacing: QuasarSpacing.s1) {
                Button("Resume", action: onResume)
                    .buttonStyle(.borderedProminent)
                    .tint(QuasarTheme.Accent.action)
                    .controlSize(.small)
                    .accessibilityHint("Reconnects to this session, keeping it running.")
                Button(role: .destructive) { showEndConfirmation = true } label: {
                    Text("End session (disconnects other devices)")
                        .font(.quasarUI(size: QuasarTypeScale.xs, relativeTo: .caption2))
                        .multilineTextAlignment(.leading)
                        .fixedSize(horizontal: false, vertical: true)
                }
                .buttonStyle(.bordered)
                .controlSize(.small)
                .accessibilityHint("Ends this session on the host and disconnects any other device currently playing it.")
            }
        }
        .padding(QuasarSpacing.s3)
        .frame(width: 220, alignment: .leading)
        .quasarGlass(.control, cornerRadius: QuasarRadius.control, elevation: QuasarElevation.sm)
        .accessibilityElement(children: .contain)
        .accessibilityLabel(
            "\(appName), running. "
                + [presentation.elapsedText, presentation.hostLabel].compactMap { $0 }.joined(separator: ", ")
        )
        .alert("End session (disconnects other devices)", isPresented: $showEndConfirmation) {
            Button("End session", role: .destructive, action: onEnd)
            Button("Cancel", role: .cancel) {}
        } message: {
            Text("This will disconnect any other device playing this session and end it.")
        }
    }
}
