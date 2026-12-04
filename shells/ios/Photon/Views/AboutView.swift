import QuasarCore
import QuasarPlayerKit
import SwiftUI

/// About content: client version, protocol pin, media engine, and the active server's
/// compatibility status. The same facts the macOS About panel shows, from the same
/// `clientBuildInfo()` call, so the two clients cannot disagree about what build this is.
///
/// The protocol has no "server version" field. A server names only advisory client-version
/// floors during the login handshake, so "compatibility" here means exactly that: whatever the
/// last handshake actually said, never an invented judgement.
struct AboutContent: View {
    @EnvironmentObject private var app: AppState
    @EnvironmentObject private var servers: ServerStore

    private var buildInfo: FfiClientBuildInfo { clientBuildInfo() }

    var body: some View {
        VStack(alignment: .leading, spacing: QuasarSpacing.s3) {
            row("Client version", buildInfo.clientVersion)
            row("Protocol pin", buildInfo.contractVersion)
            row("Media engine", buildInfo.mediaEngine)
            row("Server", servers.active?.name ?? "None selected")
            row("Compatibility", compatibilityStatus)
        }
    }

    private func row(_ label: String, _ value: String) -> some View {
        VStack(alignment: .leading, spacing: 2) {
            Text(label)
                .font(.quasarUI(size: QuasarTypeScale.xs, relativeTo: .caption))
                .foregroundStyle(QuasarTheme.textSecondary)
            Text(value)
                .font(.quasarMono(size: QuasarTypeScale.sm, relativeTo: .callout))
                .foregroundStyle(QuasarTheme.textPrimary)
                .textSelection(.enabled)
                .fixedSize(horizontal: false, vertical: true)
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .accessibilityElement(children: .combine)
        .accessibilityLabel("\(label): \(value)")
    }

    /// The active server's compatibility state, from whatever the last handshake told the policy.
    /// A `Compatibility` problem — the player is blocked right now by a version floor — is more
    /// specific and more current than a soft advisory, so it wins.
    private var compatibilityStatus: String {
        if let problem = app.problem, problem.kind == .compatibility {
            if let minVersion = problem.minClientVersion {
                return "Requires client \(minVersion) or later"
            }
            return problem.message
        }
        if let warning = app.compatibilityWarning {
            return warning
        }
        return servers.active == nil ? "No server selected" : "Compatible"
    }
}

/// The standalone About screen, pushed from Settings.
struct AboutView: View {
    var body: some View {
        ZStack {
            QuasarTheme.background.ignoresSafeArea()
            ScrollView {
                VStack(alignment: .leading, spacing: QuasarSpacing.s5) {
                    VStack(alignment: .leading, spacing: QuasarSpacing.s1) {
                        Text("Quasar").quasarWordmark(size: QuasarTypeScale.h2)
                            .foregroundStyle(QuasarTheme.textPrimary)
                        Text("Photon for iPhone and iPad")
                            .font(.quasarUI(size: QuasarTypeScale.sm, relativeTo: .callout))
                            .foregroundStyle(QuasarTheme.textSecondary)
                    }
                    AboutContent()
                }
                .padding(QuasarSpacing.s4)
                .frame(maxWidth: .infinity, alignment: .leading)
            }
        }
        .navigationTitle("About")
        .navigationBarTitleDisplayMode(.inline)
    }
}
