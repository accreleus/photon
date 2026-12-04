import QuasarCore
import QuasarPlayerKit
import SwiftUI

/// The library grid. Tiles adapt to the device: the same code lays out two columns on an iPhone
/// and five on an iPad, because the minimum tile width is what is fixed, not the column count.
struct LibraryView: View {
    @EnvironmentObject private var app: AppState
    @EnvironmentObject private var servers: ServerStore

    @State private var showServerList = false
    @State private var showSettings = false
    // Ending a resumable session reattaches first (a takeover, displacing whatever client is
    // actually running it) and only then stops -- so this needs an are-you-sure before it fires
    // (NCR-12 review item 2). One shared piece of state for the whole rail rather than per-row,
    // since only one confirmation can be on screen at a time.
    @State private var sessionPendingEnd: ResumableSession?

    private let columns = [
        GridItem(.adaptive(minimum: 150, maximum: 260), spacing: QuasarSpacing.s4)
    ]

    var body: some View {
        ZStack {
            QuasarTheme.background.ignoresSafeArea()
            ScrollView {
                VStack(alignment: .leading, spacing: QuasarSpacing.s4) {
                    advisories

                    if !app.activeSessions.isEmpty {
                        resumableSessions
                    }

                    FilterChipRow()

                    libraryBody
                }
                .padding(QuasarSpacing.s4)
            }
        }
        .navigationTitle(servers.active?.name ?? "Library")
        .navigationBarTitleDisplayMode(.large)
        .navigationDestination(for: String.self) { appId in
            if let item = app.apps.first(where: { $0.id == appId }) {
                AppDetailView(item: item)
            } else {
                // The library reloaded and this app is gone. Say so rather than showing a blank
                // screen the player has to guess at.
                ContentUnavailableView(
                    "No longer in this library",
                    systemImage: "questionmark.square.dashed"
                )
            }
        }
        .searchable(text: $app.searchText, prompt: "Search library")
        .refreshable { await app.refreshLibraryAwaitingProfiles() }
        .alert(
            "End session (disconnects other devices)",
            isPresented: Binding(get: { sessionPendingEnd != nil }, set: { if !$0 { sessionPendingEnd = nil } })
        ) {
            Button("End session", role: .destructive) {
                if let session = sessionPendingEnd { app.endResumableSession(session) }
                sessionPendingEnd = nil
            }
            Button("Cancel", role: .cancel) { sessionPendingEnd = nil }
        } message: {
            Text("This will disconnect any other device playing this session and end it.")
        }
        .toolbar {
            ToolbarItem(placement: .topBarTrailing) {
                Menu {
                    Button("Servers…") { showServerList = true }
                    Button("Settings…") { showSettings = true }
                    if let user = app.user {
                        Section(user.username) {
                            Button("Sign out", role: .destructive) { app.logout() }
                        }
                    }
                } label: {
                    Label("Account", systemImage: "person.crop.circle")
                }
                .accessibilityHint("Servers, settings, and sign out.")
            }
        }
        .sheet(isPresented: $showServerList) {
            ServerListView()
        }
        .sheet(isPresented: $showSettings) {
            SettingsView()
        }
    }

    /// The library's four states, kept distinct because they need four different answers. A
    /// server that failed to answer is not the same as a server with nothing to offer, and
    /// neither is the same as a filter the player set too narrowly — telling them apart is the
    /// difference between "try again" and "clear the filter".
    @ViewBuilder
    private var libraryBody: some View {
        switch app.state.library {
        case .unloaded:
            ContentUnavailableView(
                "Library not loaded",
                systemImage: "square.grid.2x2",
                description: Text("Pull to refresh, or sign in again if this persists.")
            )
            .frame(maxWidth: .infinity)
            .padding(.top, QuasarSpacing.s8)
        case .loading where app.apps.isEmpty:
            ProgressView("Loading library…")
                .tint(QuasarTheme.Accent.base)
                .frame(maxWidth: .infinity)
                .padding(.top, QuasarSpacing.s9)
        case .failed:
            ContentUnavailableView {
                Label("Could not load the library", systemImage: "exclamationmark.triangle")
            } description: {
                Text(app.problem?.message ?? "The server did not return a library.")
            } actions: {
                Button("Try again") { Task { await app.refreshLibraryAwaitingProfiles() } }
                    .buttonStyle(.borderedProminent)
                    .tint(QuasarTheme.Accent.action)
            }
            .frame(maxWidth: .infinity)
            .padding(.top, QuasarSpacing.s8)
        case .loading, .ready:
            if app.displayedApps.isEmpty {
                emptyState
            } else {
                LazyVGrid(columns: columns, spacing: QuasarSpacing.s4) {
                    ForEach(app.displayedApps) { item in
                        NavigationLink(value: item.id) {
                            LibraryTile(item: item)
                        }
                        .buttonStyle(.plain)
                    }
                }
            }
        }
    }

    @ViewBuilder
    private var advisories: some View {
        // ACC-138: the host ended the session (the game exited). Dismisses itself after a few
        // seconds; see `SessionEndedNotice` for when it appears at all.
        if let ended = app.sessionEndedNotice {
            AdvisoryBanner(
                systemImage: "info.circle",
                message: ended,
                tone: .info,
                onDismiss: { app.dismissSessionEndedNotice() }
            )
            .transition(.opacity)
        }
        if let problem = app.problem, app.launchRejection == nil {
            // A session the server ended for a reason (a revoked entitlement) is a notice, not an
            // error card (ACC-129).
            let notice = ProblemTone(problem: problem) == .notice
            AdvisoryBanner(
                systemImage: notice ? "info.circle" : "exclamationmark.triangle",
                message: problem.message,
                tone: notice ? .info : .danger,
                onDismiss: { app.dismissProblem() }
            )
        }
        if app.tokenExpiry == .expiring {
            AdvisoryBanner(
                systemImage: "clock.badge.exclamationmark",
                message: "Your sign-in expires soon. Sign in again to avoid losing a session "
                    + "mid-stream.",
                tone: .warning
            )
        }
        if let warning = app.compatibilityWarning {
            AdvisoryBanner(systemImage: "arrow.up.circle", message: warning, tone: .info)
        }
        if let warning = app.credentialPersistenceWarning {
            // A Keychain write failed for this sign-in (issue #33): the session stays live, but
            // nothing was rolled back, so this is advisory rather than blocking (v3 card, not an
            // alert), and dismissible.
            AdvisoryBanner(
                systemImage: "key.slash",
                message: warning,
                tone: .warning,
                onDismiss: { app.dismissCredentialPersistenceWarning() }
            )
        }
        if let rejection = app.launchRejection {
            StatusOverlay.admission(
                rejection,
                returnTitle: "Close",
                onReturn: { app.dismissProblem() },
                onRetry: { app.retryLaunch() }
            )
            .frame(maxWidth: .infinity)
        }
    }

    private var resumableSessions: some View {
        VStack(alignment: .leading, spacing: QuasarSpacing.s2) {
            Text("Continue playing")
                .font(.quasarDisplay(
                    size: QuasarTypeScale.h3,
                    weight: .semibold,
                    relativeTo: .headline
                ))
                .foregroundStyle(QuasarTheme.textPrimary)
            ScrollView(.horizontal, showsIndicators: false) {
                HStack(spacing: QuasarSpacing.s3) {
                    ForEach(app.activeSessions, id: \.id) { session in
                        let presentation = ResumableSessionPresentation.from(session, now: Date())
                        VStack(alignment: .leading, spacing: 4) {
                            Text(name(forAppId: session.appId))
                                .font(.quasarUI(
                                    size: QuasarTypeScale.sm,
                                    weight: .semibold,
                                    relativeTo: .callout
                                ))
                                .foregroundStyle(QuasarTheme.textPrimary)
                            if let elapsedText = presentation.elapsedText {
                                Text(elapsedText)
                                    .font(.quasarUI(size: QuasarTypeScale.xs, relativeTo: .caption))
                                    .foregroundStyle(QuasarTheme.textSecondary)
                            }
                            if let hostLabel = presentation.hostLabel {
                                Text(hostLabel)
                                    .font(.quasarMono(size: QuasarTypeScale.xs))
                                    .foregroundStyle(QuasarTheme.textTertiary)
                            }
                            HStack(spacing: QuasarSpacing.s2) {
                                Button("Resume") { app.reattach(session: session) }
                                    .buttonStyle(.borderedProminent)
                                    .tint(QuasarTheme.Accent.action)
                                    .controlSize(.small)
                                    // Every card in this rail says just "Resume" -- with two or
                                    // more sessions running, VoiceOver reading two identical
                                    // "Resume, button" labels back to back gives no way to tell
                                    // them apart without first navigating to the card's own
                                    // label. Name the app right in the action's own label too.
                                    .accessibilityLabel("Resume \(name(forAppId: session.appId))")
                                Button("End session (disconnects other devices)", role: .destructive) {
                                    sessionPendingEnd = session
                                }
                                .buttonStyle(.bordered)
                                .controlSize(.small)
                                .font(.quasarUI(size: QuasarTypeScale.xs, relativeTo: .caption2))
                                .accessibilityLabel(
                                    "End \(name(forAppId: session.appId)) session"
                                )
                                .accessibilityHint(
                                    "Disconnects other devices playing this session and ends it."
                                )
                            }
                        }
                        .padding(.horizontal, QuasarSpacing.s3)
                        .padding(.vertical, QuasarSpacing.s2)
                        .quasarGlass(.control, cornerRadius: QuasarRadius.control)
                        .accessibilityElement(children: .contain)
                        .accessibilityLabel(
                            "\(name(forAppId: session.appId)), running. "
                                + [presentation.elapsedText, presentation.hostLabel].compactMap { $0 }.joined(separator: ", ")
                        )
                    }
                }
            }
        }
    }

    /// Three different empty states, because they have three different fixes: clear the filters,
    /// change the search, or accept that this server has nothing for you.
    @ViewBuilder
    private var emptyState: some View {
        if app.apps.isEmpty {
            ContentUnavailableView(
                "No apps yet",
                systemImage: "square.grid.2x2",
                description: Text("This server has not published any apps to your account.")
            )
            .frame(maxWidth: .infinity)
            .padding(.top, QuasarSpacing.s8)
        } else if !app.activeFilterChips.isEmpty {
            ContentUnavailableView {
                Label("No matches", systemImage: "line.3.horizontal.decrease.circle")
            } description: {
                Text(
                    app.searchText.isEmpty
                        ? "No app in this library matches the filters you have on."
                        : "Nothing matches “\(app.searchText)” with these filters on."
                )
            } actions: {
                Button("Clear filters") { app.activeFilterChips = [] }
                    .buttonStyle(.bordered)
            }
            .frame(maxWidth: .infinity)
            .padding(.top, QuasarSpacing.s8)
        } else {
            ContentUnavailableView(
                "No matches",
                systemImage: "magnifyingglass",
                description: Text("Nothing in this library matches “\(app.searchText)”.")
            )
            .frame(maxWidth: .infinity)
            .padding(.top, QuasarSpacing.s8)
        }
    }

    private func name(forAppId id: String) -> String {
        app.apps.first { $0.id == id }?.name ?? "Running session"
    }
}

/// The v3 filter chips. Each is a pill that toggles one predicate in `LibrarySearch.filter`;
/// the filtering itself happens off the main actor in `AppState`, so a toggle here never blocks
/// the scroll.
private struct FilterChipRow: View {
    @EnvironmentObject private var app: AppState

    var body: some View {
        ScrollView(.horizontal, showsIndicators: false) {
            HStack(spacing: QuasarSpacing.s2) {
                ForEach(LibraryFilterChip.allCases) { chip in
                    let isOn = app.activeFilterChips.contains(chip)
                    Button {
                        app.toggleFilterChip(chip)
                    } label: {
                        Text(chip.title)
                            .font(.quasarUI(
                                size: QuasarTypeScale.sm,
                                weight: isOn ? .semibold : .regular,
                                relativeTo: .callout
                            ))
                            .foregroundStyle(
                                isOn ? QuasarTheme.Accent.text : QuasarTheme.textSecondary
                            )
                            .padding(.horizontal, QuasarSpacing.s3)
                            .padding(.vertical, QuasarSpacing.s2)
                            .background(
                                isOn ? QuasarTheme.Accent.soft : QuasarTheme.Ink.surface,
                                in: Capsule()
                            )
                            .overlay(
                                Capsule().stroke(
                                    isOn ? QuasarTheme.Accent.base : QuasarTheme.Line.hairline,
                                    lineWidth: 1
                                )
                            )
                    }
                    .buttonStyle(.plain)
                    .accessibilityAddTraits(isOn ? [.isSelected] : [])
                    .accessibilityHint("Filters the library to \(chip.title.lowercased()) apps.")
                }
            }
            // The row scrolls horizontally, so let a chip's pill reach the screen edge rather
            // than clipping against the grid's inset.
            .padding(.horizontal, 1)
        }
    }
}

/// One library tile: cover art, name, and the stream the server advertises for it.
private struct LibraryTile: View {
    let item: LibraryApp

    var body: some View {
        VStack(alignment: .leading, spacing: QuasarSpacing.s2) {
            CoverArtView(url: item.coverUrl, title: item.name, identity: item.id)
                .aspectRatio(3.0 / 4.0, contentMode: .fill)
                .clipShape(RoundedRectangle(cornerRadius: QuasarRadius.panel))
                .overlay(alignment: .bottomTrailing) {
                    if let spec = item.specPillText {
                        Text(spec)
                            .font(.quasarMono(size: QuasarTypeScale.xs, weight: .medium))
                            .foregroundStyle(QuasarTheme.textPrimary)
                            .padding(.horizontal, QuasarSpacing.s2)
                            .padding(.vertical, 3)
                            .background(QuasarTheme.Glass.strong, in: Capsule())
                            .padding(QuasarSpacing.s2)
                    }
                }
            Text(item.name)
                .font(.quasarUI(size: QuasarTypeScale.sm, weight: .medium, relativeTo: .callout))
                .foregroundStyle(QuasarTheme.textPrimary)
                .lineLimit(2, reservesSpace: true)
                .multilineTextAlignment(.leading)
        }
        .accessibilityElement(children: .combine)
        .accessibilityLabel(item.name)
        .accessibilityValue(item.specPillText ?? "")
    }
}
