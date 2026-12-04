import QuasarCore
import SwiftUI
import QuasarPlayerKit

/// About content: client version, protocol pin, selected media engine, and the active server's
/// compatibility status (NCR-09 item 2). Shared by the Settings → About section (embedded) and
/// the standard app-menu "About Photon" command (`AboutSheet`, below).
///
/// The protocol has no literal "server version" field to show — a server names only advisory
/// client-version floors/latest during the login handshake (`minimum_client_version` /
/// `latest_client_version`), never its own version. So "server version/compat status" here means
/// exactly that: whichever advisory the last handshake produced, or "compatible" when none did.
struct AboutContent: View {
    @EnvironmentObject var app: AppState
    @EnvironmentObject var servers: ServerStore

    private var buildInfo: FfiClientBuildInfo { clientBuildInfo() }

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            HStack(spacing: 12) {
                AccretionMark(size: 36)
                VStack(alignment: .leading, spacing: 2) {
                    Text("Photon")
                        .font(.quasarDisplay(size: QuasarTypeScale.h2, weight: .semibold, relativeTo: .title2))
                        .foregroundStyle(.primary)
                    Text("Version \(buildInfo.clientVersion)")
                        .font(.quasarUI(size: QuasarTypeScale.sm, relativeTo: .callout))
                        .foregroundStyle(.secondary)
                }
            }
            .accessibilityElement(children: .combine)
            .accessibilityLabel("Photon, version \(buildInfo.clientVersion)")

            Divider()

            VStack(alignment: .leading, spacing: 8) {
                row("Client version", buildInfo.clientVersion)
                row("Protocol pin", buildInfo.contractVersion)
                row("Media engine", buildInfo.mediaEngine)
                row("Server", servers.active?.name ?? "None selected")
                row("Compatibility", compatibilityStatus)
            }

            Link("Third-party licenses", destination: licensesURL)
                .font(.quasarUI(size: QuasarTypeScale.sm, relativeTo: .callout))
                .foregroundStyle(.primary)
                .accessibilityHint("Opens the bundled third-party license document.")
        }
    }

    private func row(_ label: String, _ value: String) -> some View {
        HStack(alignment: .top) {
            Text(label)
                .font(.quasarUI(size: QuasarTypeScale.sm, relativeTo: .callout))
                .foregroundStyle(.secondary)
                .frame(width: 110, alignment: .leading)
            Text(value)
                .font(.quasarMono(size: QuasarTypeScale.sm, relativeTo: .callout))
                .foregroundStyle(.primary)
                .textSelection(.enabled)
        }
        .accessibilityElement(children: .combine)
        .accessibilityLabel("\(label): \(value)")
    }

    /// The active server's compatibility state, from whatever the last handshake actually told
    /// the policy — never invented. A `Compatibility` problem (e.g. the player is currently
    /// blocked at sign-in by a 426) takes precedence over a milder soft warning, since it is the
    /// more specific and more current statement about this server.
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

    /// `dev-app.sh`/`package-macos.sh` stage the license text into the app bundle at
    /// `Contents/Resources/ThirdPartyLicenses/GStreamer-macOS.md`; that bundled copy — not a
    /// repo-relative path that does not exist at runtime — is what a packaged app can actually
    /// open. Falls back to the repo doc only in a dev/SwiftPM run with no such bundle resource
    /// (e.g. `swift run` outside `dev-app.sh`), so the link is never dead in either case.
    private var licensesURL: URL {
        if let bundled = Bundle.main.url(
            forResource: "GStreamer-macOS", withExtension: "md",
            subdirectory: "ThirdPartyLicenses"
        ) {
            return bundled
        }
        return URL(fileURLWithPath: #filePath)
            .deletingLastPathComponent() // Views/
            .deletingLastPathComponent() // QuasarClient/
            .deletingLastPathComponent() // Sources/
            .deletingLastPathComponent() // macos/
            .deletingLastPathComponent() // shells/
            .appendingPathComponent("docs/licenses/gstreamer-macos.md")
    }
}

/// The app-menu "About Photon" presentation: `AboutContent` plus a Close button, for the
/// `CommandGroup(replacing: .appInfo)` command (which has no natural dismiss of its own the way
/// a `Settings`-sheet-embedded section does).
struct AboutSheet: View {
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        VStack(alignment: .leading, spacing: 16) {
            AboutContent()
            HStack {
                Spacer()
                Button("Close") { dismiss() }
                    .buttonStyle(.borderedProminent)
                    .tint(QuasarTheme.Accent.action)
            }
        }
        .padding(24)
        .frame(width: 420)
        .background(QuasarTheme.background)
    }
}
