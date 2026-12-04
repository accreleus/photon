import QuasarCore
import QuasarPlayerKit
import SwiftUI

/// The session surface.
///
/// There is deliberately no video here yet. iOS has no media engine in the core
/// (`NoMediaEngine`), so the honest thing to render is the session lifecycle the policy is
/// actually reporting plus a plain statement of why no picture will arrive — not a black
/// rectangle that looks like a stream about to start. See
/// `docs/research/ios-media-engine-feasibility-2026-09-03.md`.
///
/// Everything on this screen is derived from `FfiPlayerState`. When an engine does land, the only
/// change here is that the placeholder is replaced by the render layer; the phase overlays,
/// teardown and problem handling are already the policy's and stay as they are.
struct PlayView: View {
    @EnvironmentObject private var app: AppState
    // NCR-16 review #159: Increase Contrast support for the textQuaternary metadata block below.
    @Environment(\.colorSchemeContrast) private var colorSchemeContrast

    var body: some View {
        ZStack {
            QuasarTheme.Ink.core.ignoresSafeArea()
            surface
            overlay
        }
        .statusBarHidden()
        // A session is the whole device; the home indicator competes with a full-bleed surface.
        .persistentSystemOverlays(.hidden)
        .overlay(alignment: .topTrailing) { endSessionButton }
    }

    /// The engine-shaped hole. It states the limitation rather than implying a stream is coming.
    private var surface: some View {
        VStack(spacing: QuasarSpacing.s3) {
            Image(systemName: "play.slash")
                .font(.system(size: 40))
                .foregroundStyle(QuasarTheme.textTertiary)
            Text("No media engine on iOS yet")
                .font(.quasarDisplay(
                    size: QuasarTypeScale.h3,
                    weight: .semibold,
                    relativeTo: .headline
                ))
                .foregroundStyle(QuasarTheme.textSecondary)
            Text(
                "This build can sign in, browse the library and drive a session end to end, but "
                    + "it cannot decode or present video. The session below is real."
            )
            .font(.quasarUI(size: QuasarTypeScale.sm, relativeTo: .callout))
            .foregroundStyle(QuasarTheme.textTertiary)
            .multilineTextAlignment(.center)
            .frame(maxWidth: 420)

            if let session = app.state.session {
                sessionFacts(session)
            }
        }
        .padding(QuasarSpacing.s6)
    }

    private func sessionFacts(_ session: FfiActiveSession) -> some View {
        VStack(spacing: 2) {
            if let stream = session.stream {
                Text("\(stream.width)×\(stream.height) @ \(stream.fps) · \(stream.bitrateKbps) kbps")
            }
            if let serverState = session.serverState {
                Text("server: \(serverState)")
            }
            if let id = session.id {
                Text(id)
            }
        }
        .font(.quasarMono(size: QuasarTypeScale.xs))
        .foregroundStyle(QuasarIncreaseContrast.resolvedTextQuaternary(for: colorSchemeContrast))
        .padding(.top, QuasarSpacing.s3)
        .accessibilityElement(children: .combine)
    }

    /// The phase overlays, keyed on what the policy reports — the same vocabulary the macOS shell
    /// renders, so the two clients describe a session identically.
    @ViewBuilder
    private var overlay: some View {
        if let rejection = app.launchRejection {
            StatusOverlay.admission(
                rejection,
                onReturn: { app.returnToLibrary() },
                onRetry: { app.retryLaunch() }
            )
        } else if let session = app.state.session {
            switch session.phase {
            case .launching, .queued, .assigned, .starting, .connecting, .signaling,
                 .waitingForFirstFrame:
                // Every pre-frame phase is a rung of the same ladder (#112), so they share one
                // view that says which rung this is — rather than two cards that each say
                // "working" and leave the player guessing whether anything moved.
                LaunchJourneyView(
                    phase: session.phase,
                    detail: session.stateDetail,
                    onCancel: { app.cancelLaunch() }
                )
            case .playing:
                // Unreachable while `NoMediaEngine` is the candidate — an attach never succeeds —
                // but the case is spelled out rather than defaulted, so adding an engine does not
                // silently land the player on the "unknown phase" card.
                EmptyView()
            case .reconnecting:
                TransientBanner(
                    systemImage: "arrow.triangle.2.circlepath",
                    title: "Reconnecting",
                    detail: "Recovering the connection (attempt \(session.reconnectAttempt))\(backoffSuffix(session))."
                )
            case .reattaching, .failover:
                TransientBanner(
                    systemImage: "arrow.triangle.2.circlepath",
                    title: "Reconnecting",
                    detail: "The transport dropped; re-establishing the session\(backoffSuffix(session))."
                )
            case .swapping:
                TransientBanner(
                    systemImage: "rectangle.2.swap",
                    title: "Switching app",
                    detail: "Keeping the stream while the host swaps."
                )
            case .hostLost:
                StatusOverlay(
                    systemImage: "bolt.horizontal.circle",
                    title: "Host lost",
                    detail: "The machine running your session went away. Recovering\(backoffSuffix(session)).",
                    showSpinner: true,
                    showReturn: true,
                    onReturn: { app.returnToLibrary() }
                )
            case .stopping:
                StatusOverlay(
                    systemImage: "stop.circle",
                    title: "Ending session",
                    detail: "Releasing the host.",
                    showSpinner: true
                )
            case .stopped:
                StatusOverlay(
                    systemImage: "checkmark.circle",
                    title: "Session ended",
                    detail: "The host has been released.",
                    showReturn: true,
                    onReturn: { app.returnToLibrary() }
                )
            case .rejected:
                // NCR-12 item 2: a launch refused with `SessionInUse` (409 home_in_use) is not an
                // admission failure -- another client already holds this home's session, and the
                // remedy is to take it over, not retry.
                if app.problem?.kind == .sessionInUse {
                    let sessionId = app.problem?.sessionId
                    StatusOverlay(
                        systemImage: "person.crop.circle.badge.exclamationmark",
                        title: "Your session is running elsewhere",
                        detail: "Another client already has this home's session. Take over to reconnect here, or cancel to go back.",
                        showReturn: true,
                        returnTitle: "Cancel",
                        onReturn: { app.returnToLibrary() },
                        retryTitle: sessionId != nil ? "Take over" : nil,
                        onRetry: sessionId.map { id in { app.reattach(sessionId: id) } }
                    )
                }
                // The server declined; nothing broke. When the policy classified *why* — no host,
                // quota — the admission card carries the retry affordance the code actually
                // allows, which a generic failure card cannot.
                else if let failure = app.launchRejection {
                    StatusOverlay.admission(
                        failure,
                        onReturn: { app.returnToLibrary() },
                        onRetry: { app.retryLaunch() }
                    )
                } else {
                    StatusOverlay(
                        systemImage: "nosign",
                        title: "Session refused",
                        detail: app.problem?.message
                            ?? session.stateDetail
                            ?? "The server declined this session.",
                        showReturn: true,
                        onReturn: { app.returnToLibrary() }
                    )
                }
            case .failed:
                StatusOverlay(
                    systemImage: "exclamationmark.triangle",
                    title: "Session failed",
                    detail: app.problem?.message
                        ?? session.stateDetail
                        ?? "The session ended unexpectedly.",
                    showReturn: true,
                    onReturn: { app.returnToLibrary() }
                )
            case .takenOver:
                StatusOverlay(
                    systemImage: "person.2.slash",
                    title: "Taken over",
                    detail: "This session was claimed by another device.",
                    showReturn: true,
                    onReturn: { app.returnToLibrary() }
                )
            }
        }
    }


    /// NCR-12 item 3: a short "retrying in Ns" clause appended to the recovery banners/cards,
    /// from `ActiveSession.next_attempt_at_ms` vs. the shell's own current monotonic time -- `""`
    /// once the deadline has passed (the attempt is imminent/in flight) or when the policy has
    /// not published one.
    private func backoffSuffix(_ session: FfiActiveSession) -> String {
        guard let nextAttemptAtMs = session.nextAttemptAtMs else { return "" }
        let nowMs = UInt64(DispatchTime.now().uptimeNanoseconds / 1_000_000)
        guard nextAttemptAtMs > nowMs else { return "" }
        return ", retrying in \((nextAttemptAtMs - nowMs) / 1000)s"
    }

    private var endSessionButton: some View {
        Button {
            app.endSession()
        } label: {
            Label("End session", systemImage: "xmark")
                .labelStyle(.iconOnly)
                .padding(QuasarSpacing.s3)
        }
        .buttonStyle(.plain)
        .foregroundStyle(QuasarTheme.textSecondary)
        .padding(QuasarSpacing.s2)
        .accessibilityLabel("End session")
        .accessibilityHint("Ends the current session and returns to the library.")
    }
}
