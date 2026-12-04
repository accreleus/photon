import QuasarCore
import QuasarPlayerKit
import SwiftUI

/// The one state-keyed presentation for admission failures (spec §3). Both triggers — a rejected
/// launch and a mid-session admission failure — arrive as the same `FfiPlayerProblem` from the
/// policy now, so there is one classification and one card instead of two divergent paths.
enum AdmissionFailure: Equatable {
    /// `refusal`: which `no_host_available`/`capacity_exhausted`/`host_not_ready` refusal it was,
    /// so the card can say "Steam is restarting" (ACC-129). `nil` from a core that did not say.
    case noHost(refusal: FfiLaunchRefusalKind?)
    case quotaExceeded

    /// The policy's own classification. Anything else is not an admission failure and belongs in
    /// the problem banner instead.
    init?(problem: FfiPlayerProblem) {
        switch problem.kind {
        case .noHost: self = .noHost(refusal: problem.launchRefusal)
        case .quotaExceeded: self = .quotaExceeded
        default: return nil
        }
    }

    var systemImage: String {
        switch self {
        case .noHost: return "server.rack"
        case .quotaExceeded: return "person.crop.circle.badge.exclamationmark"
        }
    }

    var title: String {
        switch self {
        case let .noHost(refusal): return refusal?.title ?? "No host available"
        case .quotaExceeded: return "Session limit reached"
        }
    }

    var detail: String {
        switch self {
        case let .noHost(refusal):
            return refusal?.detail
                ?? "No online host can serve this session right now. This is usually temporary."
        case .quotaExceeded:
            return "You are at your concurrent-session limit. End another session, then try again."
        }
    }

    /// `no_host_available` is a retryable admission code (control-api.md), so it gets a Retry
    /// button. Quota is retryable only once one of the caller's own sessions ends; the proper
    /// "stop an existing session" link needs a core `GET /v1/sessions` method that does not exist
    /// yet (spec §2.1), so quota stays copy-only for now.
    var isRetryable: Bool {
        // `home_host_unavailable` takes an administrator, so a Retry button would be a lie
        // (ACC-129). Every other refusal, and an untyped one, may land differently next time.
        if case let .noHost(refusal) = self { return refusal != .homeHostUnavailable }
        return false
    }
}

/// An inline, non-blocking advisory strip for what the policy is telling the player about outside
/// a session: a sticky problem, an expiring token, a build the server says is behind.
///
/// Dismissal is offered only where dismissing means something — the policy's problem is sticky by
/// design (it survives the heartbeat so the player actually sees it) and `DismissProblem` is the
/// only thing that clears it. A token warning has no dismiss because ignoring it does not make it
/// stop being true.
struct AdvisoryBanner: View {
    enum Tone {
        case danger
        case warning
        case info

        var colors: QuasarTheme.StateColor {
            switch self {
            case .danger: return QuasarTheme.State.danger
            case .warning: return QuasarTheme.State.warning
            case .info: return QuasarTheme.State.info
            }
        }
    }

    let systemImage: String
    let message: String
    let tone: Tone
    var onDismiss: (() -> Void)?

    var body: some View {
        HStack(spacing: QuasarSpacing.s2) {
            Image(systemName: systemImage).foregroundStyle(tone.colors.text)
            Text(message)
                .font(.quasarUI(size: QuasarTypeScale.sm, relativeTo: .callout))
                .foregroundStyle(QuasarTheme.textPrimary)
                .frame(maxWidth: .infinity, alignment: .leading)
            if let onDismiss {
                Button("Dismiss", action: onDismiss)
                    .buttonStyle(.plain)
                    .font(.quasarUI(size: QuasarTypeScale.sm, relativeTo: .footnote))
                    .foregroundStyle(QuasarTheme.textSecondary)
                    .accessibilityHint("Clears this message.")
            }
        }
        .padding(.horizontal, QuasarSpacing.s4)
        .padding(.vertical, QuasarSpacing.s2)
        .background(tone.colors.background)
        .overlay(alignment: .bottom) {
            Rectangle().fill(tone.colors.line).frame(height: 1)
        }
        .accessibilityElement(children: .combine)
        .accessibilityLabel(message)
    }
}

/// A centered, blocking status card for pre-frame progress and terminal / admission states.
struct StatusOverlay: View {
    let systemImage: String
    let title: String
    let detail: String
    /// Show a progress spinner alongside the icon (for in-progress states like starting/connecting).
    var showSpinner: Bool = false
    var showReturn: Bool = false
    /// Label for the return/dismiss button ("Return to library" mid-session, "Close" when the
    /// failure is already presented over the library).
    var returnTitle: String = "Return to library"
    var onReturn: (() -> Void)? = nil
    /// Optional retry affordance (retryable admission codes — spec §3).
    var retryTitle: String? = nil
    var onRetry: (() -> Void)? = nil

    /// The shared admission-failure card: same copy + affordances at launch time and mid-session.
    static func admission(
        _ failure: AdmissionFailure,
        returnTitle: String = "Return to library",
        onReturn: @escaping () -> Void,
        onRetry: (() -> Void)? = nil
    ) -> StatusOverlay {
        StatusOverlay(
            systemImage: failure.systemImage,
            title: failure.title,
            detail: failure.detail,
            showReturn: true,
            returnTitle: returnTitle,
            onReturn: onReturn,
            retryTitle: failure.isRetryable ? "Try again" : nil,
            onRetry: failure.isRetryable ? onRetry : nil
        )
    }

    var body: some View {
        VStack(spacing: 12) {
            Image(systemName: systemImage).font(.system(size: 44)).foregroundStyle(QuasarTheme.textPrimary)
            Text(title)
                .font(.quasarDisplay(size: QuasarTypeScale.h2, weight: .semibold, relativeTo: .title2))
                .foregroundStyle(QuasarTheme.textPrimary)
            Text(detail)
                .font(.quasarUI(size: QuasarTypeScale.base, relativeTo: .body))
                .foregroundStyle(QuasarTheme.textSecondary)
                .multilineTextAlignment(.center)
            if showSpinner {
                ProgressView().controlSize(.small)
                    .accessibilityLabel("Working")
            }
            HStack(spacing: 12) {
                if let retryTitle, let onRetry {
                    Button(retryTitle, action: onRetry)
                        .buttonStyle(.borderedProminent)
                        .tint(QuasarTheme.Accent.action)
                    if showReturn {
                        Button(returnTitle) { onReturn?() }
                            .buttonStyle(.bordered)
                    }
                } else if showReturn {
                    Button(returnTitle) { onReturn?() }
                        .buttonStyle(.borderedProminent)
                        .tint(QuasarTheme.Accent.action)
                }
            }
        }
        .padding(28)
        .quasarGlass(.strong, cornerRadius: QuasarRadius.feature, elevation: QuasarElevation.lg)
        .frame(maxWidth: 360)
        .accessibilityElement(children: .contain)
        .accessibilityLabel(title)
        .accessibilityValue(detail)
    }
}

/// A slim, top-anchored, non-blocking banner for mid-session transient states (reconnecting /
/// failover). Unlike `StatusOverlay` it does **not** obscure the play surface — the last decoded
/// frame stays visible behind it while the connection recovers.
struct TransientBanner: View {
    let systemImage: String
    let title: String
    let detail: String

    var body: some View {
        VStack {
            HStack(spacing: 10) {
                ProgressView().controlSize(.small)
                Image(systemName: systemImage).foregroundStyle(QuasarTheme.Accent.text)
                VStack(alignment: .leading, spacing: 1) {
                    Text(title)
                        .font(.quasarUI(size: QuasarTypeScale.base, weight: .semibold, relativeTo: .callout))
                        .foregroundStyle(QuasarTheme.textPrimary)
                    Text(detail)
                        .font(.quasarUI(size: QuasarTypeScale.xs, relativeTo: .caption))
                        .foregroundStyle(QuasarTheme.textSecondary)
                }
            }
            .padding(.horizontal, 14)
            .padding(.vertical, 10)
            .quasarGlass(.control, cornerRadius: QuasarRadius.pill, elevation: QuasarElevation.sm)
            .padding(.top, 16)
            .accessibilityElement(children: .combine)
            .accessibilityLabel(title)
            .accessibilityValue(detail)
            .accessibilityAddTraits(.updatesFrequently)
            Spacer()
        }
    }
}
