import SwiftUI
import AppKit
import QuasarPlayerKit

/// The launchable library: a searchable, sectioned grid of apps with a "Continue playing" rail, a
/// ⌘K quick launcher, and a detail sheet for launch. Mirrors the web user surface's
/// library/search/detail/launch behavior (not pixels) — plan Track C1.
enum LibraryDestination: Hashable { case home, library, settings }

struct LibraryView: View {
    @EnvironmentObject var app: AppState
    @EnvironmentObject var settings: Settings
    @EnvironmentObject var servers: ServerStore

    @State private var focusLaunchSettings = false
    @State private var selected: LibraryApp?
    @FocusState private var focusedAppId: String?
    /// Shared by the native toolbar field and the keyboard search shortcut.
    @FocusState private var searchFocused: Bool
    /// The grid's current viewport width, tracked so gamepad-driven moves (which have no
    /// per-render closure to capture the column count from, unlike arrow-key `onMoveCommand`) can
    /// compute the same column count `sectionedGrid` used to lay out the last render.
    @State private var gridWidth: CGFloat = 0
    @Environment(\.accessibilityReduceMotion) private var reduceMotionForGrid
    /// Out-of-session gamepad -> UI navigation (Track D step 3). Owned and polled by `HomeView`
    /// (NCR-13 story 50: it also drives the server sidebar, and only one poller may exist at a
    /// time) -- this view claims/relinquishes its callbacks rather than owning the instance.
    @ObservedObject var gamepadNav: GamepadUINavigator
    /// Whether `HomeView`'s gamepad region currently targets this view's grid (vs. the sidebar).
    let isGamepadRegionActive: Bool
    /// Bumped by `HomeView` when a Settings sheet closes and this view's region was already
    /// active throughout, so this view has no `isGamepadRegionActive` transition to react to
    /// (review #117, item 6).
    let gamepadReclaimToken: Int
    /// Run once this view's Settings sheet closes; `HomeView` restores shoulder-button region
    /// shifting and re-wires the region that was active while it was open.
    let onSettingsGamepadRelinquish: () -> Void
    /// Server-sidebar action retained for preview and shell callers.
    let onShowServers: () -> Void
    var destination: LibraryDestination = .home

    #if DEBUG || PHOTON_DEV_TOOLS
    /// `HudPreview`-only (`--scene library --open-app <name>`): id of a tile to preselect on
    /// first appearance, so its detail band already renders in a snapshot with no pointer to open
    /// it with. Nil at every real call site (`HomeView`'s). Read once, in `onAppear` below, rather
    /// than at init, because `app`/`app.displayedApps` (an `@EnvironmentObject`) is not populated
    /// yet inside this struct's own initializer.
    private let previewInitialSelectedAppId: String?
    #endif

    // Keep portrait covers consistent across sections, accounting for content insets.
    private static let tileMinWidth: CGFloat = 160
    private static let gridSpacing: CGFloat = QuasarSpacing.s4

    #if DEBUG || PHOTON_DEV_TOOLS
    /// `HudPreview`-only initial-selection hook. `selected` are private `@State`,
    /// so nothing outside this file can set them -- the compiler-synthesized memberwise init this
    /// type otherwise gets already excludes them, which is exactly right for the one real call
    /// site (`HomeView`'s), where the band only ever opens from a tap. Same parameter list and
    /// order as the implicit init, with one appended defaulted param, so that call site is
    /// unaffected. Compiled out entirely outside DEBUG/PHOTON_DEV_TOOLS, where the implicit
    /// memberwise init is what actually ships.
    init(
        gamepadNav: GamepadUINavigator,
        isGamepadRegionActive: Bool,
        gamepadReclaimToken: Int,
        onSettingsGamepadRelinquish: @escaping () -> Void,
        onShowServers: @escaping () -> Void,
        destination: LibraryDestination = .home,
        previewInitialSelectedAppId: String? = nil
    ) {
        _gamepadNav = ObservedObject(wrappedValue: gamepadNav)
        self.isGamepadRegionActive = isGamepadRegionActive
        self.gamepadReclaimToken = gamepadReclaimToken
        self.onSettingsGamepadRelinquish = onSettingsGamepadRelinquish
        self.onShowServers = onShowServers
        self.destination = destination
        self.previewInitialSelectedAppId = previewInitialSelectedAppId
    }
    #endif

    var body: some View {
        ZStack {
            content
                .opacity(selected == nil ? 1 : 0)
                .allowsHitTesting(selected == nil)
                .accessibilityHidden(selected != nil)
            if let selected {
                AppDetailView(app: selected, gamepadNav: gamepadNav,
                              onGamepadRelinquish: onSettingsGamepadRelinquish,
                              onClose: closeDetail, focusLaunchSettings: focusLaunchSettings)
                    .environmentObject(app)
                    .id(selected.id)
            }
            // Launch-time admission rejection — the same state-keyed card the play screen shows
            // for the FSM's no-host/quota states (spec §3). Presented here because the detail
            // sheet dismisses synchronously on Launch, before the async rejection arrives.
            if let failure = app.launchRejection {
                Color.black.opacity(0.35).ignoresSafeArea()
                StatusOverlay.admission(
                    failure,
                    returnTitle: "Close",
                    onReturn: { app.dismissProblem() },
                    onRetry: { app.retryLaunch() }
                )
            }
            if app.showQuickLauncher {
                QuickLauncherView()
            }
        }
        .navigationTitle(selected == nil ? (destination == .home ? "Home" : "Library") : "")
        .toolbar {
            ToolbarItem(placement: .navigation) {
                if selected != nil {
                    Button(action: closeDetail) { Label("Back", systemImage: "chevron.left") }
                        .help("Back to \(destination == .home ? "Home" : "Library")")
                }
            }
            ToolbarItem(placement: .automatic) {
                Button { app.refreshLibrary() } label: {
                    Label("Refresh Library", systemImage: "arrow.clockwise")
                }
                .help(refreshHelp)
                .accessibilityHint(refreshHelp)
            }
            ToolbarItem(placement: .principal) {
                HStack(spacing: 6) {
                    Image(systemName: "magnifyingglass").foregroundStyle(.secondary)
                    TextField("Search apps", text: $app.searchText)
                        .textFieldStyle(.plain)
                        .focused($searchFocused)
                    if !app.searchText.isEmpty {
                        Button { app.searchText = "" } label: {
                            Image(systemName: "xmark.circle.fill")
                        }
                        .buttonStyle(.plain)
                        .accessibilityLabel("Clear search")
                    }
                }
                .padding(6)
                .frame(width: 220)
            }
        }
        .background(searchShortcut)
        .background(
            Button("Find apps") { searchFocused = true }
                .keyboardShortcut("f", modifiers: .command)
                .frame(width: 0, height: 0)
                .hidden()
        )
        .onAppear {
            app.activeFilterChips.removeAll()
            if isGamepadRegionActive { wireGamepadNavigator() }
        }
        #if DEBUG || PHOTON_DEV_TOOLS
        .onAppear {
            guard let id = previewInitialSelectedAppId,
                  let item = app.displayedApps.first(where: { $0.id == id })
                    ?? app.apps.first(where: { $0.id == id })
            else { return }
            selected = item
        }
        #endif
        .onChange(of: destination) { _ in selected = nil }
        .onChange(of: isGamepadRegionActive) { active in
            if active { wireGamepadNavigator() }
        }
        .onChange(of: gamepadReclaimToken) { _ in
            if isGamepadRegionActive { wireGamepadNavigator() }
        }
    }

    /// A hidden, zero-size key-equivalent for web-parity's `/` (see `searchFocused`'s doc
    /// comment). An ordinary `TextField` first-responder consumes a plain printable key before
    /// key-equivalent matching sees it, so typing "/" while already in the search field (or any
    /// other text field) inserts the character instead of re-triggering this -- the same
    /// activeTag guard `useHomeKeys.ts` writes out explicitly comes for free on macOS.
    private var searchShortcut: some View {
        Button("Focus search") { searchFocused = true }
            .keyboardShortcut("/", modifiers: [])
            .frame(width: 0, height: 0)
            .opacity(0)
            .accessibilityHidden(true)
    }

    // MARK: - Gamepad UI navigation (Track D step 3)

    /// Wire `GamepadUINavigator`'s callbacks to this view's existing focus/sheet/overlay state.
    /// Reuses `moveFocus` (the same machinery arrow-key `onMoveCommand` drives) rather than
    /// forking a second navigation path.
    private func wireGamepadNavigator() {
        gamepadNav.onMove = { direction in
            // The rejection card is modal over the grid; it has no grid position to move through.
            guard app.launchRejection == nil else { return }
            guard let current = focusedAppId else {
                focusedAppId = libraryFlatOrder.first
                return
            }
            moveFocus(from: current, in: libraryFlatOrder, columns: columnCount(for: gridWidth), direction: direction)
        }
        gamepadNav.onActivate = {
            // Session-overlay buttons (NCR-13 story 50): while the launch-rejection card is up, A
            // is its primary action -- retry when the rejection allows it, otherwise there is
            // nothing more useful than dismissing, which B already does.
            if let failure = app.launchRejection {
                if failure.isRetryable { app.retryLaunch() }
                return
            }
            activateFocused()
        }
        gamepadNav.onBack = { dismissTopmostOverlay() }
        gamepadNav.onMenu = { app.showQuickLauncher = true }
    }

    /// A (buttonA) on the focused tile. One-interaction launch path lands with Track C2
    /// (`AppState`/`AppDetailView` launch-flow work, in progress in parallel); until it merges,
    /// gamepad A opens the same detail sheet a single mouse click does — this is intentionally the
    /// only call site to swap when C2's API lands.
    private func activateFocused() {
        guard let id = focusedAppId,
              let item = app.displayedApps.first(where: { $0.id == id })
                ?? app.continuePlaying.first(where: { $0.id == id })
        else { return }
        // Gamepad-A = the same one-interaction launch as Return/double-click (C2 x D3):
        // remembered profile launches immediately; first launch routes through the sheet.
        quickLaunch(item)
    }

    /// B (buttonB): dismiss whichever overlay is currently on top — detail sheet, quick launcher,
    /// or the launch-rejection card — in that priority order.
    private func dismissTopmostOverlay() {
        if selected != nil {
            selected = nil
        } else if app.showQuickLauncher {
            app.showQuickLauncher = false
        } else if app.launchRejection != nil {
            app.dismissProblem()
        }
    }

    /// The full library in section-then-grid render order (independent of column count) — the
    /// same order `sectionedGrid` flattens per-section for arrow-key navigation. Shared so gamepad
    /// navigation moves through exactly the tiles the grid actually rendered.
    ///
    /// Built from `app.displayedApps` (search text + filter chips, debounced/off-actor — see
    /// `AppState.scheduleDisplayedAppsUpdate`), not `app.filteredApps`, so roving focus always
    /// moves through exactly what is currently on screen.
    private var libraryFlatOrder: [String] {
        let overrides = SectionOverrideStore.load()
        let groups = LibraryGrouping.group(app.displayedApps, overrides: overrides)
        return groups.flatMap { $0.apps.map(\.id) }
    }

    /// The five distinct states story 1 asks for: loading (skeleton, not a spinner), failure
    /// (problem card, unauthorized vs unreachable), empty (illustrated, with a refresh action),
    /// populated, with freshness available on the toolbar refresh control.
    private var content: some View {
        VStack(spacing: 0) {
            advisories
            Group {
                if app.isLibraryLoading && app.apps.isEmpty {
                    loadingSkeleton
                } else if let failure = app.libraryFailureReason, app.apps.isEmpty {
                    failureCard(failure)
                } else if app.apps.isEmpty {
                    emptyLibraryState
                } else if app.displayedApps.isEmpty {
                    ContentUnavailableCompat(
                        title: "No matches",
                        subtitle: app.searchText.isEmpty
                            ? "No apps match the selected filters."
                            : "No apps match “\(app.searchText)”."
                    )
                } else {
                    library
                }
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity)
        }
        .background(QuasarTheme.background)
        .modifier(ReturnKeyLaunch(targetApp: selected == nil ? focusedApp : nil, action: quickLaunch))

    }

    /// The three things the policy can be telling the player about, in the order they matter:
    /// a sticky problem it is reporting, a token that is about to expire (there is no refresh
    /// endpoint, so the only remedy is signing in again *before* it bites), and a build the server
    /// says is behind.
    ///
    /// An admission rejection is deliberately excluded — it has its own state-keyed card over the
    /// grid, with the retry affordance its code allows.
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
                systemImage: notice
                    ? "info.circle"
                    : problem.retryable ? "exclamationmark.triangle" : "xmark.octagon",
                message: problem.message,
                tone: notice ? .info : .danger,
                onDismiss: { app.dismissProblem() }
            )
        }
        if let expiry = app.tokenExpiry, expiry != .fresh {
            // Expiring/Expired both need the same remedy — sign in again before the token dies
            // mid-stream, since there is no refresh endpoint (NCR-09 item 1). `app.logout()`
            // clears the dead/dying token and routes back to `LoginView`; the server entry's
            // pin/HTTP-acknowledgement is untouched (item 4), so the next sign-in reconnects
            // without re-prompting for either.
            AdvisoryBanner(
                systemImage: "clock.badge.exclamationmark",
                message: expiry == .expired
                    ? "Your sign-in has expired. Sign in again to launch a session."
                    : "Your sign-in expires shortly. Sign in again before starting a session.",
                tone: .warning,
                actionTitle: "Sign in again",
                onAction: { app.logout() }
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
    }

    private var refreshHelp: String {
        guard let age = app.libraryAge() else { return "Refresh Library" }
        let relative = Self.relativeAgeFormatter.localizedString(
            for: Date().addingTimeInterval(-age), relativeTo: Date()
        )
        return "Refresh Library — last refreshed \(relative)"
    }

    private static let relativeAgeFormatter: RelativeDateTimeFormatter = {
        let formatter = RelativeDateTimeFormatter()
        formatter.unitsStyle = .abbreviated
        return formatter
    }()

    // MARK: - Loading / failure / empty states (NCR-10 story 1)

    /// Skeleton tiles, not a spinner: the shape of the eventual grid, shimmering gently (gated on
    /// Reduce Motion — a static muted block when motion is off).
    private var loadingSkeleton: some View {
        ScrollView {
            LazyVGrid(
                columns: Array(repeating: GridItem(.flexible(), spacing: Self.gridSpacing), count: max(columnCount(for: gridWidth), 1)),
                spacing: Self.gridSpacing
            ) {
                ForEach(0..<12, id: \.self) { _ in SkeletonTile() }
            }
            .padding(QuasarSpacing.s4)
        }
        .accessibilityElement(children: .ignore)
        .accessibilityLabel("Loading library")
        .accessibilityAddTraits(.updatesFrequently)
    }

    /// A problem card distinguishing an unreachable server (retryable) from an unauthorized one
    /// (the fix is signing in again, not retrying the same request) — story 12.
    private func failureCard(_ failure: LibraryFailureReason) -> some View {
        Group {
            switch failure {
            case let .unreachable(message):
                StatusOverlay(
                    systemImage: "wifi.exclamationmark",
                    title: "Can't reach the server",
                    detail: message,
                    showReturn: false,
                    retryTitle: "Retry",
                    onRetry: { app.refreshLibrary() }
                )
            case let .unauthorized(message):
                StatusOverlay(
                    systemImage: "person.crop.circle.badge.xmark",
                    title: "Sign-in required",
                    detail: message,
                    showReturn: true,
                    returnTitle: "Sign in again",
                    onReturn: { app.logout() }
                )
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
    }

    /// Illustrated empty state (the account genuinely has no apps — distinct from "no matches"
    /// for the current search/filters, which stays `ContentUnavailableCompat`).
    private var emptyLibraryState: some View {
        VStack(spacing: QuasarSpacing.s4) {
            Image(systemName: "square.stack.3d.up.slash")
                .font(.system(size: 44, weight: .light))
                .foregroundStyle(QuasarTheme.textTertiary)
            VStack(spacing: QuasarSpacing.s1) {
                Text("No apps available")
                    .font(.quasarDisplay(size: QuasarTypeScale.h3, weight: .semibold, relativeTo: .headline))
                    .foregroundStyle(QuasarTheme.textPrimary)
                Text("The library is empty for this account.")
                    .font(.quasarUI(size: QuasarTypeScale.base, relativeTo: .callout))
                    .foregroundStyle(QuasarTheme.textSecondary)
            }
            Button("Refresh") { app.refreshLibrary() }
                .buttonStyle(.borderedProminent)
                .tint(QuasarTheme.Accent.action)
                .accessibilityHint("Checks the server again for available apps.")
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .accessibilityElement(children: .combine)
    }

    // MARK: - Library body (rail + sections)

    private var library: some View {
        GeometryReader { geo in
            ScrollView {
                VStack(alignment: .leading, spacing: QuasarSpacing.s6) {
                    if !app.activeSessions.isEmpty { activeSessionsRail }
                    if destination == .home && app.searchText.isEmpty && !app.continuePlaying.isEmpty {
                        continueRail
                    }
                    sectionedGrid(width: geo.size.width)
                }
                .padding(.vertical, QuasarSpacing.s4)
            }
            .onAppear { gridWidth = geo.size.width }
            .onChange(of: geo.size.width) { gridWidth = $0 }
        }
    }

    private var activeSessionsRail: some View {
        VStack(alignment: .leading, spacing: QuasarSpacing.s2) {
            sectionHeader("Continue Playing")
            ScrollView(.horizontal, showsIndicators: false) {
                HStack(spacing: QuasarSpacing.s4) {
                    ForEach(app.activeSessions, id: \.id) { session in
                        let appName = app.apps.first(where: { $0.id == session.appId })?.name ?? session.appId
                        ContinuePlayingCard(
                            appName: appName,
                            presentation: ResumableSessionPresentation.from(session, now: Date()),
                            onResume: { app.reattach(session: session) },
                            onEnd: { app.endResumableSession(session) }
                        )
                    }
                }
                .padding(.horizontal, QuasarSpacing.s4)
            }
        }
    }

    private var continueRail: some View {
        VStack(alignment: .leading, spacing: QuasarSpacing.s2) {
            sectionHeader("Continue Playing")
            ScrollView(.horizontal, showsIndicators: false) {
                HStack(spacing: QuasarSpacing.s4) {
                    ForEach(app.continuePlaying) { item in
                        LibraryTile(
                            app: item,
                            fixedWidth: 100,
                            focusedAppId: $focusedAppId,
                            isGamepadActive: gamepadNav.isGamepadActive,
                            isOpen: selected?.id == item.id,
                            isRunning: isRunning(item),
                            onSelect: { openDetail(item) },
                            onSettings: { openDetail(item, settings: true) },
                            onPlay: { onPlay(item) },
                            onSetSection: { _ in },
                            onMove: { _ in }, // the rail isn't part of the arrow-nav grid order
                            onMouseActivity: { gamepadNav.noteMouseActivity() }
                        )
                    }
                }
                .padding(.horizontal, QuasarSpacing.s4)
            }
            .frame(height: 196)

        }
        .quasarAnimation(QuasarMotion.ease(), reduceMotion: reduceMotionForGrid, value: selected?.id)
    }

    /// The sectioned (or, with ≤1 non-empty section, flat) grid — plan Track C1's grouping
    /// heuristic (`LibraryGrouping`), driven by the persisted manual-override map.
    private func sectionedGrid(width: CGFloat) -> some View {
        let overrides = SectionOverrideStore.load()
        let groups = LibraryGrouping.group(app.displayedApps, overrides: overrides)
        let columns = columnCount(for: width)
        let flatOrder = libraryFlatOrder

        return VStack(alignment: .leading, spacing: QuasarSpacing.s6) {
            if groups.count <= 1 {
                // Single non-empty section: flat grid, no header.
                grid(apps: groups.first?.apps ?? [], columns: columns, flatOrder: flatOrder, width: width)
            } else {
                ForEach(groups, id: \.section) { group in
                    VStack(alignment: .leading, spacing: QuasarSpacing.s2) {
                        sectionHeader(group.section.rawValue)
                        grid(apps: group.apps, columns: columns, flatOrder: flatOrder, width: width)
                    }
                }
            }
        }
    }

    /// Explicit cell widths keep artwork from changing the grid's measured width.
    private func grid(apps: [LibraryApp], columns: Int, flatOrder: [String], width: CGFloat) -> some View {
        let cols = max(columns, 1)
        let cellWidth = max(1, (width - 2 * QuasarSpacing.s4 - CGFloat(cols - 1) * Self.gridSpacing) / CGFloat(cols))
        let rows = stride(from: 0, to: apps.count, by: cols).map { start in
            Array(apps[start..<min(start + cols, apps.count)])
        }
        return VStack(alignment: .leading, spacing: Self.gridSpacing) {
            ForEach(Array(rows.enumerated()), id: \.offset) { _, row in
                HStack(alignment: .top, spacing: Self.gridSpacing) {
                    ForEach(row) { item in
                        tile(for: item, flatOrder: flatOrder, columns: cols, width: cellWidth)
                    }
                    if row.count < cols {
                        ForEach(0..<(cols - row.count), id: \.self) { _ in
                            Color.clear.frame(width: cellWidth, height: cellWidth * 1.5)
                        }
                    }
                }

            }
        }
        .padding(.horizontal, QuasarSpacing.s4)
        .quasarAnimation(QuasarMotion.ease(), reduceMotion: reduceMotionForGrid, value: selected?.id)
    }

    private func tile(for item: LibraryApp, flatOrder: [String], columns: Int, width: CGFloat) -> some View {
        LibraryTile(
            app: item,
            fixedWidth: width,
            focusedAppId: $focusedAppId,
            isGamepadActive: gamepadNav.isGamepadActive,
            isOpen: selected?.id == item.id,
            isRunning: isRunning(item),
            onSelect: { openDetail(item) },
                            onSettings: { openDetail(item, settings: true) },
            onPlay: { onPlay(item) },
            onSetSection: { section in SectionOverrideStore.setOverride(section, forAppId: item.id) },
            onMove: { direction in moveFocus(from: item.id, in: flatOrder, columns: columns, direction: direction) },
            onMouseActivity: { gamepadNav.noteMouseActivity() }
        )
    }

    private func closeDetail() {
        let id = selected?.id
        selected = nil
        focusedAppId = id
    }

    private func openDetail(_ item: LibraryApp, settings: Bool = false) {
        focusLaunchSettings = settings
        selected = item
    }

    /// This app owns a live/resumable session (web-parity gap #2: `isRunning`).
    private func isRunning(_ item: LibraryApp) -> Bool {
        app.activeSessions.contains { $0.appId == item.id }
    }

    /// The tile's play control: resumes the live session it owns, or launches it fresh — the same
    /// one-interaction decision `quickLaunch` already makes for first-launch vs. remembered-profile
    /// apps, extended with the "already running" case web's `isRunning`/`data-action="resume"`
    /// covers.
    private func onPlay(_ item: LibraryApp) {
        if let session = app.activeSessions.first(where: { $0.appId == item.id }) {
            app.reattach(session: session)
        } else {
            quickLaunch(item)
        }
    }

    /// The currently-focused tile's app (grid or rail), for `ReturnKeyLaunch`.
    private var focusedApp: LibraryApp? {
        guard let id = focusedAppId else { return nil }
        return app.displayedApps.first { $0.id == id } ?? app.continuePlaying.first { $0.id == id }
    }

    /// Direct Play reuses an available choice, otherwise lets the server select its default.
    private func quickLaunch(_ item: LibraryApp) {
        app.launch(app: item, profileId: app.rememberedProfile(for: item)?.profileId, codec: AppState.codec(app.rememberedProfile(for: item)?.codec))
    }

    private func sectionHeader(_ title: String) -> some View {
        Text(title)
            .font(.quasarDisplay(size: QuasarTypeScale.h3, weight: .semibold, relativeTo: .title3))
            .tracking(0.3)
            .foregroundStyle(QuasarTheme.textPrimary)
            .padding(.horizontal, QuasarSpacing.s4)
            .accessibilityAddTraits(.isHeader)
    }

    /// Approximate the number of columns the grid is currently laying out (matches the previous
    /// `.adaptive(minimum: 200)` sizing), so arrow-key navigation can step by row.
    private func columnCount(for width: CGFloat) -> Int {
        guard width > 0 else { return 1 }
        let cols = Int((max(0, width - 2 * QuasarSpacing.s4) + Self.gridSpacing) / (Self.tileMinWidth + Self.gridSpacing))
        return max(cols, 1)
    }

    /// Keyboard arrow navigation within one flattened, in-render-order id list (a grid section,
    /// or the flat single-section grid). Left/right step by one; up/down step by the current
    /// column count. Approximate at section boundaries (a partially-filled last row), which is an
    /// acceptable trade-off for "arrow navigation works" rather than pixel-exact row tracking.
    private func moveFocus(from currentId: String, in order: [String], columns: Int, direction: MoveCommandDirection) {
        guard let idx = order.firstIndex(of: currentId) else { return }
        let delta: Int
        switch direction {
        case .left: delta = -1
        case .right: delta = 1
        case .up: delta = -columns
        case .down: delta = columns
        @unknown default: return
        }
        let newIdx = idx + delta
        guard order.indices.contains(newIdx) else { return }
        focusedAppId = order[newIdx]
    }
}

/// The v3 "live" kicker (`home.html`'s "Session live · 24:18 on host-01" pattern): a small
/// success-colored pulsing dot plus label, marking a tile as an active/reconnectable session.
/// The pulse respects Reduce Motion (steady dot, no animation) per the cross-cutting motion rule.
private struct LiveSessionKicker: View {
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @State private var pulse = false

    var body: some View {
        HStack(spacing: 5) {
            Circle()
                .fill(QuasarTheme.State.success.base)
                .frame(width: 6, height: 6)
                .opacity(reduceMotion ? 1 : (pulse ? 1 : 0.4))
                .onAppear {
                    guard !reduceMotion else { return }
                    withAnimation(.easeInOut(duration: 1.1).repeatForever(autoreverses: true)) {
                        pulse = true
                    }
                }
            Text("Session live")
                .font(.quasarUI(size: QuasarTypeScale.xs, weight: .semibold, relativeTo: .caption2))
                .foregroundStyle(QuasarTheme.State.success.text)
        }
        .padding(.horizontal, QuasarSpacing.s4)
        .accessibilityElement(children: .ignore)
        .accessibilityLabel("Session live")
    }
}

/// Return-key launch for the focused tile (plan Track C2's one-interaction launch: "Return/
/// double-click… launches immediately"). `onKeyPress` needs macOS 14+; the deployment target is
/// 13, so older runtimes fall back to double-click/context-menu launch only — the modifier is a
/// no-op there rather than a compile-time requirement bump.
private struct ReturnKeyLaunch: ViewModifier {
    let targetApp: LibraryApp?
    let action: (LibraryApp) -> Void

    func body(content: Content) -> some View {
        if #available(macOS 14.0, *) {
            content.onKeyPress(.return) {
                guard let targetApp else { return .ignored }
                action(targetApp)
                return .handled
            }
        } else {
            content
        }
    }
}

/// A small back-compat stand-in for `ContentUnavailableView` (available on newer macOS only).
struct ContentUnavailableCompat: View {
    let title: String
    let subtitle: String
    var body: some View {
        VStack(spacing: 8) {
            Image(systemName: "tray").font(.system(size: 40)).foregroundStyle(QuasarTheme.textTertiary)
            Text(title)
                .font(.quasarDisplay(size: QuasarTypeScale.h3, weight: .semibold, relativeTo: .headline))
                .foregroundStyle(QuasarTheme.textPrimary)
            Text(subtitle)
                .font(.quasarUI(size: QuasarTypeScale.base, relativeTo: .callout))
                .foregroundStyle(QuasarTheme.textSecondary)
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .accessibilityElement(children: .combine)
    }
}

/// One shimmering placeholder tile for `loadingSkeleton`, matching `LibraryTile`'s footprint so
/// the grid doesn't jump when real tiles replace it.
private struct SkeletonTile: View {
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @State private var shimmer = false

    // Web-parity gap #2: matches `LibraryTile`'s 2:3 portrait footprint (was 16:10 + a separate
    // title row) so the grid doesn't jump when real tiles replace these.
    var body: some View {
        RoundedRectangle(cornerRadius: QuasarRadius.panel)
            .fill(QuasarTheme.Ink.surfaceRaised)
            .aspectRatio(2.0 / 3.0, contentMode: .fit)
            .opacity(reduceMotion ? 1 : (shimmer ? 0.55 : 1))
        .onAppear {
            guard !reduceMotion else { return }
            withAnimation(.easeInOut(duration: 0.9).repeatForever(autoreverses: true)) {
                shimmer = true
            }
        }
        .accessibilityHidden(true)
    }
}
