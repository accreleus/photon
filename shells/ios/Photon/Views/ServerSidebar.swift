import QuasarPlayerKit
import SwiftUI

/// The iPad sidebar: the saved control planes, always visible, with the active one marked.
///
/// Same content as `ServerListView`'s sheet — deliberately, since it is the same list and the
/// same actions — but presented as a persistent column rather than something you open and
/// dismiss. On a tablet, switching servers is a normal thing to do mid-session; on a phone it is
/// a trip into settings.
struct ServerSidebar: View {
    @EnvironmentObject private var app: AppState
    @EnvironmentObject private var servers: ServerStore

    @State private var showAddServer = false
    @State private var showSettings = false

    var body: some View {
        List(selection: selection) {
            Section("Servers") {
                ForEach(servers.servers) { server in
                    ServerRow(server: server, isActive: server.id == servers.activeServerId)
                        .tag(server.id)
                        .contentShape(Rectangle())
                        .onTapGesture { app.switchServer(to: server.id) }
                }
                .onDelete { offsets in
                    for index in offsets {
                        app.removeServer(id: servers.servers[index].id)
                    }
                }
            }
        }
        .listStyle(.sidebar)
        .navigationTitle("Photon")
        .toolbar {
            ToolbarItem(placement: .primaryAction) {
                Menu {
                    Button {
                        showAddServer = true
                    } label: {
                        Label("Add server", systemImage: "plus")
                    }
                    Button {
                        showSettings = true
                    } label: {
                        Label("Settings", systemImage: "gearshape")
                    }
                } label: {
                    Label("More", systemImage: "ellipsis.circle")
                }
                .accessibilityHint("Add a server, or open settings.")
            }
        }
        .sheet(isPresented: $showAddServer) { AddServerView() }
        .sheet(isPresented: $showSettings) { SettingsView() }
    }

    /// Selection is derived from the store, and setting it is what switches servers — so the
    /// sidebar highlight can never disagree with which server the player is actually on.
    private var selection: Binding<UUID?> {
        Binding(
            get: { servers.activeServerId },
            set: { id in
                guard let id else { return }
                app.switchServer(to: id)
            }
        )
    }
}

struct ServerRow: View {
    let server: ServerEntry
    let isActive: Bool

    var body: some View {
        HStack(spacing: QuasarSpacing.s3) {
            Image(systemName: isActive ? "largecircle.fill.circle" : "circle")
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
                    .lineLimit(1)
                    .truncationMode(.middle)
            }
            Spacer(minLength: 0)
        }
        .accessibilityElement(children: .combine)
        .accessibilityLabel(server.name)
        .accessibilityValue(isActive ? "active server" : "")
        .accessibilityAddTraits(isActive ? [.isSelected] : [])
    }
}
