import SwiftUI
import QuasarPlayerKit

/// The landing layout (spec §3.2 UX): a server rail on the left, the active server's content on
/// the right — its library when signed in, its login prompt when not. Selecting a server *is* the
/// explicit switch action; each row shows live sign-in state and reveals a configure cog on hover.
struct HomeView: View {
    @EnvironmentObject var app: AppState
    @EnvironmentObject var settings: Settings
    @EnvironmentObject var servers: ServerStore

    @Environment(\.accessibilityReduceTransparency) private var reduceTransparency
    @State private var showAddServer = false
    @State private var configuring: ServerEntry?
    @State private var columnVisibility: NavigationSplitViewVisibility = .all
    @State private var destination: LibraryDestination? = .home

    /// Owned here, not by `LibraryView` (NCR-13 story 50): the sidebar and the library grid are
    /// siblings under this view, and `GamepadUINavigator` polls unconditionally on a timer -- two
    /// independent instances attached at once would both act on every button press. One shared
    /// instance + a region concept (below) means exactly one poller ever exists while `route !=
    /// .play`, matching the isolation `GamepadCapture`'s in-session path already relies on.
    @StateObject private var gamepadNav = GamepadUINavigator()
    @FocusState private var focusedServerId: UUID?
    @State private var gamepadRegion: GamepadRegion = .content
    /// Bumped to tell `LibraryView` "reclaim your gamepad wiring now" when Settings closes and
    /// the content region was already active the whole time -- `isGamepadRegionActive` itself
    /// won't have changed, so `LibraryView`'s own `onChange(of:)` never fires for that case
    /// (review #117, item 6).
    @State private var gamepadReclaimToken = 0

    /// Which pane gamepad Up/Down/Left/Right/A currently targets. Shifted by the left/right
    /// shoulder buttons (`GamepadUINavigator.onShiftRegion`), never by Left/Right themselves, so a
    /// multi-column library grid keeps those for in-grid movement.
    private enum GamepadRegion { case sidebar, content }

    var body: some View {
        NavigationSplitView(columnVisibility: $columnVisibility) {
            sidebar
                .navigationSplitViewColumnWidth(min: 190, ideal: 230, max: 300)
        } detail: {
            if showAddServer {
                AddServerView(onBack: { showAddServer = false })
                    .environmentObject(app)
            } else if destination == .settings {
                SettingsView(gamepadNav: gamepadNav, onGamepadRelinquish: onSettingsGamepadRelinquish,
                             configuring: $configuring, onBack: { destination = .home }, onAddServer: { showAddServer = true })
            } else {
                switch app.route {
                case .library:
                    LibraryView(
                        gamepadNav: gamepadNav,
                        isGamepadRegionActive: gamepadRegion == .content,
                        gamepadReclaimToken: gamepadReclaimToken,
                        onSettingsGamepadRelinquish: onSettingsGamepadRelinquish,
                        onShowServers: revealSidebar,
                        destination: destination ?? .home
                    )
                default:
                    LoginView(gamepadNav: gamepadNav, onSettingsGamepadRelinquish: onSettingsGamepadRelinquish)
                }
            }
        }
        .background(NativeToolbarStyle(reduceTransparency: reduceTransparency))
        .toolbarBackground(reduceTransparency ? AnyShapeStyle(Color(red: 0.045, green: 0.05, blue: 0.075)) : AnyShapeStyle(.ultraThinMaterial), for: .windowToolbar)
        .toolbarBackground(.visible, for: .windowToolbar)
        .preferredColorScheme(.dark)
        .tint(.primary)
        .onChange(of: app.showSettings) { showing in
            if showing { destination = .settings }
        }
        .onChange(of: destination) { selected in
            showAddServer = false
            app.showSettings = selected == .settings
        }
        .onAppear {
            if app.showSettings { destination = .settings }
            installShiftRegionHandler()
            if gamepadRegion == .sidebar { wireSidebarGamepadNavigation() }
            gamepadNav.attach()
        }
        .onDisappear { gamepadNav.detach() }
        .onChange(of: gamepadRegion) { region in
            if region == .sidebar { wireSidebarGamepadNavigation() }
            // `.content`'s wiring is (re-)installed by `LibraryView`'s own
            // `onChange(of: isGamepadRegionActive)` -- see its doc comment.
        }
    }

    private func revealSidebar() {
        columnVisibility = .all
    }

    /// Shoulder-button region shifting (review #117, item 2): `SettingsView` claims
    /// `onShiftRegion` to a no-op while its sheet is presented, since a shoulder press flipping
    /// which pane is "active" underneath a modal sheet would silently rewire the sidebar/content
    /// closures the player can no longer see or reach. `onSettingsGamepadRelinquish` restores
    /// this handler once the sheet closes.
    private func installShiftRegionHandler() {
        gamepadNav.onShiftRegion = { [self] _ in
            gamepadRegion = (gamepadRegion == .sidebar) ? .content : .sidebar
        }
    }

    /// Run once a Settings sheet presented from either `LibraryView` or `LoginView` closes:
    /// restores shoulder-button region shifting, then re-wires gamepad input for whichever region
    /// was active the whole time Settings was open -- "return to the region that opened it"
    /// (review #117, item 6), which this satisfies for free since `gamepadRegion` itself could
    /// not have changed while `onShiftRegion` was claimed by Settings.
    private func onSettingsGamepadRelinquish() {
        installShiftRegionHandler()
        if gamepadRegion == .sidebar {
            wireSidebarGamepadNavigation()
        } else {
            gamepadReclaimToken += 1
        }
    }

    /// Sidebar roving focus (NCR-13 story 50): Up/Down cycles servers via the same pure stepper
    /// the library grid's non-grid screens share (`GamepadRovingFocus`); A switches to the
    /// focused server, matching a click on its row.
    private func wireSidebarGamepadNavigation() {
        gamepadNav.onMove = { direction in
            focusedServerId = GamepadRovingFocus.step(
                in: servers.servers.map(\.id), from: focusedServerId, direction: direction
            )
        }
        gamepadNav.onActivate = {
            if let focusedServerId { app.switchServer(to: focusedServerId) }
        }
        gamepadNav.onBack = {}
        gamepadNav.onMenu = { app.showQuickLauncher = true }
    }

    private var sidebar: some View {
        VStack(spacing: 0) {
            List(selection: $destination) {
                Label("Home", systemImage: "house").tag(LibraryDestination.home)
                Label("Library", systemImage: "square.grid.2x2").tag(LibraryDestination.library)
                Label("Settings", systemImage: "gearshape").tag(LibraryDestination.settings)
            }
            .listStyle(.sidebar)
            Divider()
            List(selection: activeSelection) {
                Section("Servers") {
                    ForEach(servers.servers) { entry in
                        ServerRow(
                            entry: entry,
                            isActive: entry.id == servers.activeServerId,
                            configure: { configuring = entry; destination = .settings }
                        )
                        .tag(entry.id)
                        .focused($focusedServerId, equals: entry.id)
                    }
                    .onMove { from, to in servers.move(fromOffsets: from, toOffset: to) }
                }
            }
            .listStyle(.sidebar)
            .frame(height: min(CGFloat(servers.servers.count) * 34 + 40, 220))
            Divider()
            Menu {
                if app.route == .library {
                    Text(app.user?.username ?? "Account")
                    Button("Refresh Library") { app.refreshLibrary() }
                    Button("Sign Out") { app.logout() }
                    Divider()
                }
            } label: {
                Label(app.user?.username ?? "Account", systemImage: "person.crop.circle")
                    .frame(maxWidth: .infinity, alignment: .leading)
            }
            .menuStyle(.borderlessButton)
            .foregroundStyle(.primary)
            .tint(.primary)
            .padding(12)
            Button {
                showAddServer = true
            } label: {
                Label("Add Server", systemImage: "plus")
                    .font(.quasarUI(size: QuasarTypeScale.sm, relativeTo: .footnote))
                    .foregroundStyle(.primary)
                    .frame(maxWidth: .infinity, alignment: .leading)
            }
            .buttonStyle(.plain)
            .padding(10)
            .accessibilityHint("Adds a new control-plane server to the sidebar.")
        }
    }

    /// Sidebar selection ⇄ active server. Setting it is the switch action.
    private var activeSelection: Binding<UUID?> {
        Binding(
            get: { servers.activeServerId },
            set: { id in
                if let id { app.switchServer(to: id) }
            }
        )
    }
}

/// Compact server identity; configuration is available through Settings or the context menu.
private struct ServerRow: View {
    let entry: ServerEntry
    let isActive: Bool
    let configure: () -> Void

    /// Loaded off the main actor (`Keychain.hasSignInAsync`) instead of read synchronously on
    /// every body re-render (NCR-09 item 3) — a `SecItemCopyMatching` call per row per re-render
    /// was the worst offender in this file, since `List` re-evaluates row bodies often.
    @State private var isSignedIn = false

    var body: some View {
        HStack(spacing: 8) {
            Circle()
                .fill(isSignedIn ? QuasarTheme.State.success.base : QuasarTheme.textQuaternary)
                .frame(width: 7, height: 7)
                .help(isSignedIn ? "Signed in" : "Not signed in")
                .accessibilityHidden(true)
            VStack(alignment: .leading, spacing: 1) {
                Text(entry.name)
                    .font(.quasarUI(size: QuasarTypeScale.base, relativeTo: .body))
                    .lineLimit(1)
            }
            Spacer(minLength: 4)

        }
        .padding(.vertical, 2)
        .contentShape(Rectangle())
        .contextMenu {
            Button("Configure…", action: configure)
        }
        .accessibilityElement(children: .combine)
        .accessibilityLabel(entry.name)
        .accessibilityValue(isSignedIn ? "Signed in" : "Not signed in")
        .accessibilityHint("Selects \(entry.name) as the active server.")
        .task(id: entry.id) {
            isSignedIn = await Keychain.hasSignInAsync(server: entry.id)
        }
    }
}

/// Server settings editor embedded in the main Settings pane.
struct ServerConfigView: View {
    let entry: ServerEntry
    @EnvironmentObject var app: AppState
    @EnvironmentObject var servers: ServerStore
    let onClose: () -> Void

    @State private var name = ""
    @State private var url = ""
    @State private var validationMessage: String?
    @State private var hasSavedPassword = false
    @State private var isSignedIn = false
    /// The certificate pinned for this server (SH-06), if any — loaded alongside the sign-in
    /// state so "Server settings" is where a player can review and revoke a pin, not just create
    /// one (PR #158 review: `setPinnedCertificate(nil, ...)` previously had no caller at all).
    @State private var pinnedCertificate: PinnedCertificate?
    /// Set when "Stop trusting" fails to actually clear the Keychain-backed pin -- PR #158
    /// re-review: the button used to clear `pinnedCertificate` unconditionally, so a failed
    /// revoke looked identical to a successful one while the pin was still live.
    @State private var pinRevokeError: String?
    #if DEBUG || PHOTON_DEV_TOOLS
    /// HudPreview only: shows this pin instead of reading the Keychain, so the pinned-certificate
    /// block can be rendered with no Keychain access.
    var previewPinnedCertificate: PinnedCertificate?
    #endif

    var body: some View {
        VStack(alignment: .leading, spacing: 16) {
            Text("Server settings")
                .font(.quasarDisplay(size: QuasarTypeScale.h2, weight: .semibold, relativeTo: .title2))
                .foregroundStyle(.primary)
                .accessibilityAddTraits(.isHeader)

            VStack(alignment: .leading, spacing: 6) {
                Text("Name").font(.headline)
                TextField("Server name", text: $name)
                    .accessibilityLabel("Server name")
                Text("Address").font(.headline).padding(.top, 8)
                TextField("https://your-server", text: $url)
                    .disableAutocorrection(true)
                    .accessibilityLabel("Server address")
            }
            .textFieldStyle(.roundedBorder)

            if let validationMessage {
                Text(validationMessage)
                    .font(.quasarUI(size: QuasarTypeScale.sm, relativeTo: .callout))
                    .foregroundStyle(QuasarTheme.danger)
                    .accessibilityLabel("Error: \(validationMessage)")
            }

            GroupBox("Sign-in") {
                VStack(alignment: .leading, spacing: 12) {
                    Text(isSignedIn ? "Signed in to this server." : "Not signed in.")
                        .foregroundStyle(.secondary)
                    if hasSavedPassword {
                        Text("A password is saved in Keychain for automatic sign-in.")
                            .font(.callout).foregroundStyle(.secondary)
                        Button("Forget saved password") {
                            app.forgetSavedPassword(server: entry.id)
                            hasSavedPassword = false
                        }
                    }
                    Button("Sign out") {
                        app.signOut(server: entry.id)
                        isSignedIn = false
                    }
                    .disabled(!isSignedIn)
                }
                .frame(maxWidth: .infinity, alignment: .leading)
                .padding(8)
            }

            if let pinnedCertificate {
                VStack(alignment: .leading, spacing: 4) {
                    Text(pinnedCertificate.kind == .ca ? "Trusted certificate authority" : "Trusted certificate")
                        .font(.quasarUI(size: QuasarTypeScale.xs, relativeTo: .caption))
                        .foregroundStyle(.secondary)
                    Text(pinnedCertificate.subject)
                        .font(.system(.callout, design: .monospaced))
                        .foregroundStyle(.primary)
                    Text("SHA-256: \(pinnedCertificate.sha256Display)")
                        .font(.system(.caption2, design: .monospaced))
                        .foregroundStyle(.secondary)
                        .textSelection(.enabled)
                    if let pinRevokeError {
                        Text(pinRevokeError)
                            .font(.quasarUI(size: QuasarTypeScale.xs, relativeTo: .caption))
                            .foregroundStyle(QuasarTheme.danger)
                            .accessibilityLabel("Error: \(pinRevokeError)")
                    }
                    HStack {
                        Spacer()
                        Button("Stop trusting", role: .destructive) {
                            Task {
                                // PR #158 re-review: only clear the displayed pin once the
                                // Keychain write actually succeeded -- a failed revoke must not
                                // read as "removed" while the pin is still enforced on the next
                                // connection.
                                if await app.setPinnedCertificate(nil, server: entry.id) {
                                    pinRevokeError = nil
                                    self.pinnedCertificate = nil
                                } else {
                                    pinRevokeError = "Could not remove the trusted certificate. Try again."
                                }
                            }
                        }
                        .accessibilityHint(
                            "Removes the \(pinnedCertificate.kind == .ca ? "trusted certificate authority" : "trusted certificate") " +
                            "for \(entry.name). The next connection will be refused until this server presents a " +
                            "certificate the system already trusts, or the player pins a new one."
                        )
                    }
                }
                .padding(10)
                .frame(maxWidth: .infinity, alignment: .leading)
                .overlay(RoundedRectangle(cornerRadius: 8).strokeBorder(QuasarTheme.textSecondary.opacity(0.3)))
            }

            HStack(spacing: 12) {
                Spacer()
                Button("Cancel") { onClose() }
                Button("Save") {
                    do {
                        let validated = try TransportSecurity.serverURL(url)
                        var updated = entry
                        updated.name = name.trimmingCharacters(in: .whitespacesAndNewlines)
                        updated.url = ServerEntry.normalize(validated.absoluteString)
                        app.updateServer(updated)
                        onClose()
                    } catch {
                        validationMessage = error.localizedDescription
                    }
                }
                .buttonStyle(.borderedProminent)
                .tint(QuasarTheme.Accent.action)
                .disabled(name.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty || !isValidURL)
            }
            Divider().padding(.vertical, 8)
            VStack(alignment: .leading, spacing: 8) {
                Text("Remove server").font(.headline)
                Text("Removes this saved server and its sign-in information from Photon.")
                    .font(.callout).foregroundStyle(.secondary)
                Button("Remove Server", role: .destructive) {
                    app.removeServer(id: entry.id)
                    onClose()
                }
            }
        }
        .padding(4)
        .frame(maxWidth: .infinity, alignment: .leading)
        .onAppear {
            name = entry.name
            url = entry.url
        }
        .task(id: entry.id) {
            #if DEBUG || PHOTON_DEV_TOOLS
            if let previewPinnedCertificate {
                pinnedCertificate = previewPinnedCertificate
                return
            }
            #endif
            hasSavedPassword = await Keychain.loadCredentialsAsync(server: entry.id) != nil
            isSignedIn = await Keychain.hasSignInAsync(server: entry.id)
            pinnedCertificate = await servers.securityPolicyAsync(for: entry.id).pinnedCertificate
        }
    }

    private var isValidURL: Bool {
        (try? TransportSecurity.serverURL(url)) != nil
    }
}
