import QuasarPlayerKit
import SwiftUI

/// The saved control planes (spec §3.2). Exactly one is active; switching is an explicit action
/// that tears the live session down through the outgoing player first.
struct ServerListView: View {
    @EnvironmentObject private var app: AppState
    @EnvironmentObject private var servers: ServerStore
    @Environment(\.dismiss) private var dismiss

    @State private var showAddServer = false
    /// The server whose details sheet is presented (pinned-certificate review + "Stop trusting" —
    /// PR #158 review: iOS had no surface to review or revoke a stored pin at all).
    @State private var detailServer: ServerEntry?

    var body: some View {
        NavigationStack {
            List {
                Section {
                    ForEach(servers.servers) { server in
                        Button {
                            app.switchServer(to: server.id)
                            dismiss()
                        } label: {
                            HStack(spacing: QuasarSpacing.s3) {
                                Image(
                                    systemName: server.id == servers.activeServerId
                                        ? "largecircle.fill.circle"
                                        : "circle"
                                )
                                .foregroundStyle(QuasarTheme.Accent.base)
                                VStack(alignment: .leading, spacing: 2) {
                                    Text(server.name)
                                        .font(.quasarUI(
                                            size: QuasarTypeScale.base,
                                            weight: .semibold,
                                            relativeTo: .body
                                        ))
                                        .foregroundStyle(QuasarTheme.textPrimary)
                                    Text(server.url)
                                        .font(.quasarMono(size: QuasarTypeScale.xs))
                                        .foregroundStyle(QuasarTheme.textTertiary)
                                }
                                Spacer()
                                if Keychain.hasSignIn(server: server.id) {
                                    // Answered from the Keychain, so the indicator costs no
                                    // network call and stays truthful offline.
                                    Image(systemName: "person.fill.checkmark")
                                        .foregroundStyle(QuasarTheme.textTertiary)
                                        .accessibilityHidden(true)
                                }
                            }
                            .accessibilityElement(children: .combine)
                            .accessibilityLabel(server.name)
                            .accessibilityValue(
                                [
                                    server.id == servers.activeServerId ? "active server" : nil,
                                    Keychain.hasSignIn(server: server.id) ? "signed in" : nil,
                                ].compactMap { $0 }.joined(separator: ", ")
                            )
                            .accessibilityAddTraits(
                                server.id == servers.activeServerId ? [.isSelected] : []
                            )
                        }
                        .swipeActions(edge: .leading) {
                            Button {
                                detailServer = server
                            } label: {
                                Label("Details", systemImage: "info.circle")
                            }
                            .tint(QuasarTheme.Accent.action)
                        }
                    }
                    .onDelete { offsets in
                        for index in offsets {
                            app.removeServer(id: servers.servers[index].id)
                        }
                    }
                } footer: {
                    Text(
                        "Removing a server also removes its stored token, password and " +
                        "certificate trust from the Keychain."
                    )
                }
            }
            .navigationTitle("Servers")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Done") { dismiss() }
                }
                ToolbarItem(placement: .primaryAction) {
                    Button {
                        showAddServer = true
                    } label: {
                        Label("Add server", systemImage: "plus")
                    }
                }
            }
            .sheet(isPresented: $showAddServer) {
                AddServerView()
            }
            .sheet(item: $detailServer) { server in
                ServerDetailView(entry: server)
            }
        }
    }
}

/// Per-server detail: reviews and, if the player chooses, revokes the certificate pinned for
/// that server (SH-06) — the counterpart to macOS's `ServerConfigView` pin section (PR #158
/// review). iOS has no per-server rename/URL-edit surface today, so this is scoped to what the
/// review specifically asked for rather than growing into a full settings screen.
private struct ServerDetailView: View {
    let entry: ServerEntry
    @EnvironmentObject private var app: AppState
    @EnvironmentObject private var servers: ServerStore
    @Environment(\.dismiss) private var dismiss

    @State private var pinnedCertificate: PinnedCertificate?
    /// Set when "Stop trusting" fails to actually clear the Keychain-backed pin -- PR #158
    /// re-review: this used to clear `pinnedCertificate` unconditionally, so a failed revoke
    /// looked identical to a successful one while the pin was still live.
    @State private var pinRevokeError: String?

    var body: some View {
        NavigationStack {
            List {
                Section {
                    LabeledContent("Name", value: entry.name)
                    LabeledContent("URL", value: entry.url)
                }
                Section {
                    if let pinnedCertificate {
                        VStack(alignment: .leading, spacing: QuasarSpacing.s1) {
                            Text(pinnedCertificate.kind == .ca ? "Trusted certificate authority" : "Trusted certificate")
                                .font(.quasarUI(size: QuasarTypeScale.xs, relativeTo: .caption))
                                .foregroundStyle(QuasarTheme.textSecondary)
                            Text(pinnedCertificate.subject)
                                .font(.quasarMono(size: QuasarTypeScale.sm, weight: .semibold))
                            Text("SHA-256: \(pinnedCertificate.sha256Display)")
                                .font(.quasarMono(size: QuasarTypeScale.xs))
                                .foregroundStyle(QuasarTheme.textSecondary)
                                .textSelection(.enabled)
                        }
                        Button("Stop trusting", role: .destructive) {
                            Task {
                                // PR #158 re-review: only clear the displayed pin once the
                                // Keychain write actually succeeded.
                                if await app.setPinnedCertificate(nil, server: entry.id) {
                                    pinRevokeError = nil
                                    self.pinnedCertificate = nil
                                } else {
                                    pinRevokeError = "Could not remove the trusted certificate. Try again."
                                }
                            }
                        }
                        .accessibilityHint(
                            "Removes the trusted certificate for \(entry.name). The next connection " +
                            "will be refused until this server presents a certificate the system " +
                            "already trusts, or the player pins a new one."
                        )
                        if let pinRevokeError {
                            Text(pinRevokeError)
                                .font(.quasarUI(size: QuasarTypeScale.xs, relativeTo: .caption))
                                .foregroundStyle(QuasarTheme.danger)
                        }
                    } else {
                        Text("No certificate is pinned for this server.")
                            .font(.quasarUI(size: QuasarTypeScale.sm, relativeTo: .callout))
                            .foregroundStyle(QuasarTheme.textSecondary)
                    }
                } header: {
                    Text("Certificate trust")
                }
            }
            .navigationTitle(entry.name)
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Done") { dismiss() }
                }
            }
            .task {
                pinnedCertificate = await servers.securityPolicyAsync(for: entry.id).pinnedCertificate
            }
        }
    }
}
