import SwiftUI
import QuasarCore
import QuasarPlayerKit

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
    /// A second, named affordance alongside (or instead of) dismiss — e.g. "Sign in again" on the
    /// token-expiry banner (NCR-09 item 1). Distinct from `onDismiss` because acting on it does
    /// not necessarily mean the advisory was merely acknowledged; it means the player took the
    /// remedy the banner was naming.
    var actionTitle: String?
    var onAction: (() -> Void)?

    var body: some View {
        HStack(spacing: QuasarSpacing.s2) {
            Image(systemName: systemImage).foregroundStyle(tone.colors.text)
            Text(message)
                .font(.quasarUI(size: QuasarTypeScale.sm, relativeTo: .callout))
                .foregroundStyle(QuasarTheme.textPrimary)
                .frame(maxWidth: .infinity, alignment: .leading)
            if let actionTitle, let onAction {
                Button(actionTitle, action: onAction)
                    .buttonStyle(.plain)
                    .font(.quasarUI(size: QuasarTypeScale.sm, weight: .semibold, relativeTo: .footnote))
                    .foregroundStyle(tone.colors.text)
            }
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
    /// The server's `Retry-After`, when it sent one (PR #124 review) — rendered as a live
    /// countdown (`RetryCountdownText`), not the static string it arrived as, so "try again in
    /// 30s" actually counts down instead of sitting frozen at 30 for the whole wait.
    var retryAfterSecs: UInt64? = nil
    /// The reattach attempt number, when a live recovery schedule is behind this card (NCR-12
    /// item 3) -- `0` (the default) renders nothing, since most `StatusOverlay` uses (admission,
    /// launch failure, stopped) have no attempt counter at all.
    var attempt: UInt8 = 0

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
            onRetry: failure.isRetryable ? onRetry : nil,
            retryAfterSecs: failure.retryAfterSecs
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
            if attempt > 0 {
                Text("Attempt \(attempt)")
                    .font(.quasarUI(size: QuasarTypeScale.xs, relativeTo: .caption2))
                    .foregroundStyle(QuasarTheme.textTertiary)
            }
            if let retryAfterSecs {
                RetryCountdownText(initialSeconds: retryAfterSecs)
            }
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

/// A live "try again in Ns" countdown from a server-supplied `Retry-After`, ticking down once a
/// second (PR #124 review) rather than sitting frozen at its initial value for the whole wait.
/// Used by `StatusOverlay` (admission cards) and the Queued launch rung.
struct RetryCountdownText: View {
    let initialSeconds: UInt64

    @State private var remaining: Int
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    init(initialSeconds: UInt64) {
        self.initialSeconds = initialSeconds
        _remaining = State(initialValue: Int(initialSeconds))
    }

    var body: some View {
        Text(remaining > 0 ? "Try again in \(remaining)s" : "You can try again now")
            .font(.quasarUI(size: QuasarTypeScale.sm, relativeTo: .footnote))
            .foregroundStyle(QuasarTheme.textSecondary)
            .monospacedDigit()
            .onReceive(Timer.publish(every: 1, on: .main, in: .common).autoconnect()) { _ in
                guard remaining > 0 else { return }
                remaining -= 1
            }
            // The countdown is read once by VoiceOver, not re-announced every second -- a ticking
            // announcement every second would be unusable, not merely un-fun.
            .accessibilityElement(children: .ignore)
            .accessibilityLabel(remaining > 0 ? "You can try again in \(remaining) seconds" : "You can try again now")
    }
}

/// A self-dismissing, informational, top-right toast (UI-parity gap report §1.13 / item 6 in the
/// HUD parity lane's brief): web's `.ev-toast` — distinct from `AdvisoryBanner`'s sticky,
/// actionable treatment above. A toast times out on its own; nothing the player does is required
/// to clear it, and it carries no action button — if a message needs one, it belongs in
/// `AdvisoryBanner` instead, not here.
///
/// **Not wired into `PlayView`'s overlay stack in this change.** `PlayView.swift` is outside this
/// lane's file ownership; this is a ready, typechecked component for whichever change plugs the
/// in-session overlay stack into it next (see this lane's PR description).
struct HudToast: View, Identifiable {
    let id: String
    let systemImage: String
    let message: String
    /// Matches web's `TOAST_MS` (4.2s self-dismiss).
    static let displayDuration: TimeInterval = 4.2
    var onExpire: (() -> Void)?

    var body: some View {
        HStack(spacing: QuasarSpacing.s2) {
            Image(systemName: systemImage).foregroundStyle(QuasarTheme.textPrimary)
            Text(message)
                .font(.quasarUI(size: QuasarTypeScale.sm, relativeTo: .footnote))
                .foregroundStyle(QuasarTheme.textPrimary)
        }
        .padding(.leading, 13)
        .padding(.trailing, 16)
        .padding(.vertical, 11)
        .quasarGlass(.hud, cornerRadius: QuasarRadius.control, elevation: QuasarElevation.sm)
        .task {
            try? await Task.sleep(nanoseconds: UInt64(Self.displayDuration * 1_000_000_000))
            onExpire?()
        }
        .accessibilityElement(children: .combine)
        .accessibilityLabel(message)
    }
}

/// Stacks 1+ simultaneous notices without letting them overlap (UI-parity item 6: "no
/// toast/banner distinction or stacking" was the gap). Toasts stack top-to-bottom on their own;
/// pass sticky `AdvisoryBanner`s as `banners` to stack those separately above the toasts, matching
/// web's `.session-banners` (banners) vs individually-timed `.ev-toast`s (toasts) as two distinct
/// stacks rather than one shared list.
struct HudNoticeStack: View {
    var toasts: [HudToast] = []
    var onDismissToast: (String) -> Void = { _ in }

    var body: some View {
        VStack(alignment: .trailing, spacing: QuasarSpacing.s2) {
            ForEach(toasts) { toast in
                HudToast(id: toast.id, systemImage: toast.systemImage, message: toast.message) {
                    onDismissToast(toast.id)
                }
            }
        }
        .accessibilityElement(children: .contain)
    }
}

/// A live-microphone indicator that is explicitly OUTSIDE the HUD's own auto-hide/visibility
/// rules (UI-parity gap report §1.13 / item 14 and item 6): "a live microphone must never be able
/// to become invisible." `SessionShelf`'s own idle-hide logic must never gate this view's
/// presence — callers should render it unconditionally alongside the shelf, keyed only on whether
/// the session's microphone is live, never on the shelf's `isRevealed`/auto-hide state.
struct MicHotIndicator: View {
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @State private var pulse = false

    var body: some View {
        HStack(spacing: 6) {
            Circle()
                .fill(QuasarTheme.State.danger.base)
                .frame(width: 8, height: 8)
                .opacity(reduceMotion ? 1 : (pulse ? 1 : 0.35))
                .onAppear {
                    guard !reduceMotion else { return }
                    withAnimation(.easeInOut(duration: 1.1).repeatForever(autoreverses: true)) {
                        pulse = true
                    }
                }
            Text("Mic live")
                .font(.quasarUI(size: QuasarTypeScale.xs, weight: .semibold, relativeTo: .caption2))
                .foregroundStyle(QuasarTheme.textPrimary)
        }
        .padding(.horizontal, QuasarSpacing.s3)
        .padding(.vertical, 6)
        .quasarGlass(.hud, cornerRadius: QuasarRadius.pill, elevation: QuasarElevation.sm)
        // Decorative pulse aside, this must always be legible to VoiceOver too — a live mic is
        // the one HUD-adjacent state that must never go silent in any modality.
        .accessibilityElement(children: .ignore)
        .accessibilityLabel("Microphone is live")
        .accessibilityAddTraits(.updatesFrequently)
    }
}

/// A slim, top-anchored, non-blocking banner for mid-session transient states (reconnecting /
/// failover). Unlike `StatusOverlay` it does **not** obscure the play surface — the last decoded
/// frame stays visible behind it while the connection recovers.
struct TransientBanner: View {
    let systemImage: String
    let title: String
    let detail: String
    /// Reattach-backoff progress (NCR-12 item 3), same meaning as `StatusOverlay`'s: `0`/`nil`
    /// render nothing extra.
    var attempt: UInt8 = 0
    var retryAfterSecs: UInt64? = nil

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
                    if attempt > 0 {
                        Text(retryAfterSecs.map { "Attempt \(attempt) · retrying in \($0)s" } ?? "Attempt \(attempt)")
                            .font(.quasarUI(size: QuasarTypeScale.xs, relativeTo: .caption2))
                            .foregroundStyle(QuasarTheme.textTertiary)
                            .monospacedDigit()
                    }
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
