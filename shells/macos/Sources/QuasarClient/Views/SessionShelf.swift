import AppKit
import GameController
import QuasarCore
import SwiftUI
import QuasarPlayerKit

/// The in-session HUD, consolidated (v3 gap analysis §2 "In-session overlay/HUD",
/// `session-overlay-v3.html`): one dockable element that replaces `PlayView`'s three fixed
/// overlays it used to render side by side (the controls capsule, the `LatencyHUD` panel, and the
/// capture-hint capsule). Collapsed, it is a small pill; a click/tap morphs it into a shelf with
/// three tabs -- Games, Controller & input, Performance -- docked to whichever edge the player
/// last chose.
///
/// Auto-hides after a few seconds of no pointer/gamepad activity so it never sits over the
/// stream unasked; a keyboard shortcut and an app-menu command (`AppState.sessionShelfExpanded`)
/// force it open for players who are not moving a mouse or a stick -- so a keyboard-only or
/// VoiceOver session is never the one session that cannot reach it.
///
/// **UI-parity pass (2026-09) against the Quasar web client's `hud/` (`GAP-HUD.md` in the parity
/// program's working notes).** The rest pill now carries the at-a-glance telemetry web's collapsed
/// `.hud-bar` leads with (signal glyph, live fps, app title, codec chip), the shelf's depth is
/// fixed per dock so switching tabs never resizes the frame, the Games tab is a cover-art tile
/// rail instead of plain buttons, and the Performance tab defaults to a Simple 4-card sparkline
/// view with Detailed (the pre-existing `LatencyHUD` list) one tap away. Escape closes the shelf
/// and nothing else — it never releases capture and never ends the session, because while captured
/// it belongs to the game — see `handleEscape()`. Several web
/// gaps are explicitly NOT covered here: the Display tab (core-gated — no stream/render-resolution
/// FFI surface exists yet, see the gap report's NEEDS CORE section), the Ctrl+Alt+Shift+Q/Z
/// summon/release chords (out of this lane's scope by explicit instruction), and the full
/// toast/banner stacking host (lives in `SessionOverlays.swift`, wired into `PlayView`'s overlay
/// stack — a file this lane does not own — as a follow-up).
struct SessionShelf: View {
    @EnvironmentObject var app: AppState
    /// UI-parity item 7: `hudShowSignal`/`hudShowFrameRate` -- bar-content preferences read
    /// straight from the environment, same as every other `Settings`-backed screen; `PlayView`
    /// already injects this into the environment, so no extra plumbing is needed here.
    @EnvironmentObject var settings: Settings
    @ObservedObject var media: MediaSessionController
    let isFullScreen: Bool
    let onToggleFullScreen: () -> Void
    /// UI-parity item 8: extra top inset so a top-docked HUD offsets below the codec-unsupported
    /// sticky banner (`PlayView`'s overlay stack) instead of sitting underneath it. `0` (the
    /// default) when no banner is showing, or the dock isn't `.top` -- see `edgeTopPadding`.
    var topBannerInset: CGFloat = 0
    /// ACC-143: what the power button does. `PlayView` derives it from `SessionRungPresentation`
    /// (`HudPowerAction.resolve`): cancel the launch while the loader is showing, end the session
    /// otherwise. Defaults to the latter so callers outside the play screen keep today's behaviour.
    var powerAction: HudPowerAction = .endSession

    /// Which edge the shelf docks to. Persisted (`@AppStorage`) so the player's choice survives
    /// across sessions, not just this one.
    enum Dock: String, CaseIterable, Identifiable {
        case top, bottom, leading, trailing
        var id: String { rawValue }
        var label: String {
            switch self {
            case .top: return "Top"
            case .bottom: return "Bottom"
            case .leading: return "Left"
            case .trailing: return "Right"
            }
        }
        var alignment: Alignment {
            switch self {
            case .top: return .top
            case .bottom: return .bottom
            case .leading: return .leading
            case .trailing: return .trailing
            }
        }
        /// The shelf lays its tab content out in a row when docked to a horizontal edge (more
        /// width than height to work with) and a column when docked to a vertical one.
        var isHorizontalEdge: Bool { self == .top || self == .bottom }
    }

    /// **Structured for a 4th case.** Web's shelf has a 4th tab (Display: stream/render
    /// resolution, interface scale) that this enum deliberately omits — it is core-gated (no
    /// FFI surface for resolution rungs/UI scale exists yet; see the gap report's NEEDS CORE
    /// section). `title`/`systemImage`/`tabContent`'s `switch` are exhaustive `switch`es over
    /// `Tab`, not an `if`/`else` chain, specifically so adding a `case display` later is a
    /// compiler-enforced, single-point change (every switch site fails to compile until handled)
    /// rather than a search-and-hope.
    enum Tab: String, CaseIterable, Identifiable {
        case games, controller, performance
        var id: String { rawValue }
        var title: String {
            switch self {
            case .games: return "Games"
            case .controller: return "Controller & input"
            case .performance: return "Performance"
            }
        }
        // `HudIcon`'s SF Symbol table (standing in for the mock's hand-drawn `hud/icons.tsx`
        // SVGs) -- previously duplicated as raw string literals here.
        var systemImage: String {
            switch self {
            case .games: return HudIcon.tabGames
            case .controller: return HudIcon.tabInput
            case .performance: return HudIcon.tabStats
            }
        }
    }

    enum PerformanceViewMode: String, CaseIterable, Identifiable {
        case simple, detailed
        var id: String { rawValue }
        var title: String {
            switch self {
            case .simple: return "Simple"
            case .detailed: return "Detailed"
            }
        }
    }

    @AppStorage("photon.hud.dock") private var dockRaw = Dock.bottom.rawValue
    private var dock: Dock { Dock(rawValue: dockRaw) ?? .bottom }

    @State private var viewport = CGSize(width: 1280, height: 800)
    @State private var selectedGameId: String?
    @State private var isExpanded = false
    @State private var selectedTab: Tab = .performance
    /// Web's Performance pane defaults to the 4-card sparkline Simple view, not the dense
    /// Detailed list (UI-parity gap report §1.6 / item 5).
    @State private var performanceViewMode: PerformanceViewMode = .simple
    /// NCR-15: the Performance tab's link into the diagnostics inspector.
    @State private var showDiagnostics = false
    /// Auto-hide state: `true` while recent pointer/gamepad activity keeps the pill/shelf on
    /// screen. Independent of `isExpanded` -- a collapsed pill can still be hidden, and an
    /// explicitly expanded shelf (menu/keyboard) is never hidden by the idle timer (see
    /// `onChange(of: app.sessionShelfExpanded)`).
    @State private var isRevealed = true
    @State private var idleWorkItem: DispatchWorkItem?
    /// Whether the pill currently holds VoiceOver's accessibility focus (PR #124 review item 2):
    /// auto-hide must not pull the pill out from under a player who is reading it with VoiceOver.
    @AccessibilityFocusState private var pillHasAccessibilityFocus: Bool
    /// Guards the "hidden" announcement to one post per hide, not once per idle-timer retry
    /// (`scheduleAutoHide` reschedules itself while accessibility focus holds it open) -- reset
    /// whenever the pill is revealed again, so the *next* time it hides, it announces again.
    @State private var didAnnounceHidden = false
    /// Mirrors `media.gamepadCapture.isShelfCapturingInput` (NCR-16 part 2): `true` while the
    /// player summoned the shelf with the pad chord and gameplay forwarding is paused. Kept as
    /// its own `@State` (not read directly off `media.gamepadCapture`, a plain class the view
    /// isn't observing) so the "controller captured by HUD" indicator and the tab-cycling wiring
    /// below actually redraw when it changes.
    @State private var isPadCapturingInput = false
    /// Keyboard focus lands on the Games tab button when the shelf is force-opened by keyboard
    /// (⇧⌘H) -- NCR-16 part 2: opening it should not leave a keyboard-only player still needing
    /// to hunt for it with Tab from wherever focus already was.
    @FocusState private var focusedTab: Tab?
    /// UI-parity item 4: the previous session phase, so the swap-completion toast can tell
    /// "just finished swapping" (`.swapping` -> `.playing`) apart from every other way the phase
    /// can land on `.playing` (a fresh launch, a reconnect) -- those must never fire the toast.
    @State private var lastPhase: FfiPlaybackPhase?
    /// UI-parity item 4/8: self-dismissing notices owned by this view (`HudToast`'s own 4.2s
    /// timer) -- the swap-completed toast and the connection-unstable toast both render here,
    /// same visual language, independent of `PlayView`'s separate mic/banner overlays.
    @State private var toasts: [HudToast] = []
    /// UI-parity item 8: `true` while the engine reports `clientUnsupported` health -- debounced
    /// against a single flicker of degraded health by requiring the *current* poll to say so,
    /// same as every other `currentHealth`-derived read in this view.
    @State private var didFireUnstableToastForCurrentEpisode = false

    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    private static let idleDelay: TimeInterval = 3
    /// The bar stays at the edge while the readable panel opens inward.
    private static let pillHeight = CGFloat(HudDockLayout.barCrossAxisExtent(for: .bottom))
    /// Vertical docks have their own narrow control strip.
    private static let barWidthVertical = CGFloat(HudDockLayout.barCrossAxisExtent(for: .leading))
    /// The shelf's fixed cross-axis depth, one constant per dock orientation (UI-parity item 2:
    /// web's `--shelf-h`/`--shelf-w` — "switching tabs never resizes the bar or the shelf frame").
    /// Horizontal docks (top/bottom) fix *height*; vertical docks (leading/trailing) fix *width*.
    /// Each pane's own content scrolls internally instead of growing this frame.
    private static let shelfDepthHorizontal = CGFloat(HudDockLayout.shelfDepth(for: .bottom))
    private static let shelfDepthVertical = CGFloat(HudDockLayout.shelfDepth(for: .leading))
    /// The "12px safety gap" the rest pill's right cluster keeps between the capture toggle and
    /// the danger-styled exit control, so a fumbled capture-toggle click doesn't land on Exit
    /// (UI-parity item 1).
    private static let exitSafetyGap: CGFloat = 12

    #if DEBUG || PHOTON_DEV_TOOLS
    /// `HudPreview`-only initial-state hook. `isExpanded`/`selectedTab` are private `@State`, so
    /// nothing outside this file can set them -- the compiler-synthesized memberwise init this
    /// type otherwise gets already excludes them (private stored properties with a default are
    /// left at that default, never turned into init parameters), which is exactly right for
    /// every real call site (`PlayView`'s), where the shelf always starts collapsed on
    /// Performance and only opens from a tap or `app.sessionShelfExpanded`. A headless preview
    /// has no pointer to tap with, so this is the one, explicitly gated way to start it already
    /// open on a given tab. Same parameter list and order as the implicit init, with three more
    /// defaulted params appended -- `PlayView`'s call site is unaffected. Compiled out entirely
    /// outside DEBUG/PHOTON_DEV_TOOLS, where the implicit memberwise init is what actually ships.
    init(
        media: MediaSessionController,
        isFullScreen: Bool,
        onToggleFullScreen: @escaping () -> Void,
        topBannerInset: CGFloat = 0,
        powerAction: HudPowerAction = .endSession,
        previewInitialExpanded: Bool = false,
        previewInitialTab: Tab = .performance,
        previewDetailedPerformance: Bool = false
    ) {
        self.media = media
        self.isFullScreen = isFullScreen
        self.onToggleFullScreen = onToggleFullScreen
        self.topBannerInset = topBannerInset
        self.powerAction = powerAction
        _isExpanded = State(initialValue: previewInitialExpanded)
        _selectedTab = State(initialValue: previewInitialTab)
        _performanceViewMode = State(initialValue: previewDetailedPerformance ? .detailed : .simple)
    }
    #endif

    var body: some View {
        Group {
            // NCR-16 audit finding (review #159 follow-up): fading to opacity 0 while leaving
            // the pill/shelf mounted did not remove it from the keyboard responder chain or the
            // accessibility tree -- a keyboard-only sighted user tabbing during idle time could
            // land focus on an invisible control, and VoiceOver could still land its cursor on
            // it. An ancestor '.focusable(false)' does not reliably suppress a nested Button's
            // own focusability either. Removing the content from the view tree entirely when
            // '!shouldShow' -- the audit's own suggested fix -- is what actually excludes it from
            // hit testing, keyboard focus, and the accessibility tree, all at once, for free.
            if shouldShow {
                hud
                    .transition(.opacity)
                // UI-parity item 7: Escape closes an open shelf. It must never end the session
                // (the pre-parity behavior bound it to "End session" on the Games tab's button)
                // and never release capture — while captured, Escape belongs to the game and is
                // forwarded to it; ⌃⌥⇧Z is the release. Mounted only while the shelf is open,
                // exactly like web's own rule ("when closed it belongs to the game/capture layer")
                // — this must not
                // swallow an Escape press the running game itself wants when neither applies.
                .background(escapeTrap)
                // UI-parity item 7 (partial — arrow-stepping only; the Ctrl+Alt+Shift+Q/Z summon
                // and release-only chords are explicitly out of this lane's scope): ←/→ step
                // through tabs in order while the shelf is open, wrapping, same as web's
                // `hudKeys.ts`. Mounted only while expanded, same reasoning as the Escape trap.
                .background(isExpanded ? tabStepTrap : nil)
                // UI-parity item 3: ⌃⌥⇧Q (summon, releasing capture first), ⌃⌥⇧Z (release capture
                // only), and ⇧S (open Performance) all reachable via SwiftUI's normal shortcut
                // dispatch too -- covers the NOT-captured case, where these keys never reach
                // `InputCapture`'s low-level monitor at all (`InputForwardingPolicy.shouldForward`
                // gates it on `isCaptured`). The captured case is handled independently, inside
                // `InputCapture`'s own capture-time key monitor (`onSummonChordTriggered`/
                // `onReleaseChordTriggered`), wired below in `wireChordCallbacks()` -- see that
                // function's doc comment for why the same chord needs two homes.
                .background(chordTrap)
            }
        }
        .quasarAnimation(reduceMotion ? nil : .easeInOut(duration: 0.22), reduceMotion: reduceMotion, value: isExpanded)
        .quasarAnimation(reduceMotion ? nil : .easeInOut(duration: 0.3), reduceMotion: reduceMotion, value: isRevealed)
        .quasarAnimation(reduceMotion ? nil : .easeInOut(duration: 0.3), reduceMotion: reduceMotion, value: shouldShow)
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: dock.alignment)
        .background {
            GeometryReader { proxy in
                Color.clear.onAppear { viewport = proxy.size }
                    .onChange(of: proxy.size) { viewport = $0 }
            }
        }
        .padding(.top, edgeTopPadding)
        .padding(.bottom, edgeBottomPadding)
        .padding(.leading, edgeLeadingPadding)
        .padding(.trailing, edgeTrailingPadding)
        // UI-parity item 4/8: the swap-completed and connection-unstable toasts, positioned like
        // the mock's `.ev-toast` (top-right of the whole play surface) regardless of dock --
        // `HudNoticeStack` is otherwise unused by this view (`PlayView` renders its own copy for
        // other notices), so this is a second, independent stack scoped to this view's own state.
        .overlay(alignment: .topTrailing) {
            HudNoticeStack(toasts: toasts, onDismissToast: dismissToast)
                .padding(QuasarSpacing.s4)
        }
        .onContinuousHover { _ in noteActivity() }
        .onAppear {
            noteActivity()
            media.gamepadCapture.onActivity = {
                DispatchQueue.main.async { noteActivity() }
            }
            wireGamepadChord()
            wireChordCallbacks()
            lastPhase = app.state.session?.phase
        }
        .onChange(of: app.sessionShelfExpanded) { forcedOpen in
            guard forcedOpen else { return }
            isExpanded = true
            isRevealed = true
            cancelIdleTimer()
            // Move keyboard focus into the shelf, not just visibility (NCR-16 part 2) -- a
            // keyboard-only player who pressed ⇧⌘H should not still have to Tab-hunt from
            // wherever focus already was to reach it.
            focusedTab = .games
            // One-shot: this is a request to open, not a sticky "always open" flag -- consumed
            // immediately so the idle timer resumes governing visibility afterward, same as if
            // the player had clicked the pill themselves.
            app.sessionShelfExpanded = false
        }
        .onChange(of: app.state.session?.phase) { newPhase in
            handlePhaseChange(newPhase)
        }
        .onChange(of: currentHealth?.health) { newHealth in
            handleHealthChange(newHealth)
        }
        // UI-parity item 5: "capturing input collapses [the shelf] and arms the 3s auto-hide" --
        // covers every way capture can start, not just the pill's own capture button (the stage
        // click in `PlayView`, `PlayView`'s own auto-capture-on-`.playing`, and this same button).
        .onChange(of: media.captured) { isCaptured in
            guard isCaptured else { return }
            isExpanded = false
            noteActivity()
        }
        // P06-040: a stage click while the shelf is open dismisses the shelf instead of
        // recapturing (`PlayView`'s tap gesture reads `isShelfExpanded` to choose).
        .onChange(of: isExpanded) { expanded in
            media.isShelfExpanded = expanded
        }
        .onChange(of: media.shelfDismissRequest) { _ in
            guard isExpanded else { return }
            endPadCapture()
            isExpanded = false
            noteActivity()
        }
        .onDisappear {
            // The play screen is going away (session ended, app backgrounded) -- a pending idle
            // work item firing afterward would mutate @State on a view no longer in the hierarchy
            // (PR #124 review item 3).
            cancelIdleTimer()
            endPadCapture()
        }
    }

    // MARK: - Swap bar state + toasts (UI-parity item 4/8)

    /// `true` while the core reports the session mid-swap -- the same condition `gamesTab` already
    /// used for its own inline spinner, now also driving the rest pill's bar-level state.
    private var isSwapping: Bool { app.state.session?.phase == .swapping }

    /// The target's name while swapping, from `AppState.swapTargetAppId` (see that property's doc
    /// comment for why the session's own `appId` cannot supply this yet).
    private var swapTargetName: String? {
        guard let id = app.swapTargetAppId else { return nil }
        return app.apps.first(where: { $0.id == id })?.name
    }

    /// Shelf-collapses-first (item 4: "the shelf collapses first so the two animations don't
    /// overlap") and the swap-completed toast. `lastPhase` is what lets "just finished swapping"
    /// be told apart from every other way the phase lands on `.playing`.
    private func handlePhaseChange(_ newPhase: FfiPlaybackPhase?) {
        let previous = lastPhase
        lastPhase = newPhase
        if newPhase == .swapping {
            endPadCapture()
            isExpanded = false
        } else if previous == .swapping, newPhase == .playing {
            presentToast(systemImage: "checkmark.circle", message: "Now playing \(currentAppName ?? "the app").")
        }
    }

    /// UI-parity item 8: fires the "connection is unstable" toast once per degraded episode (not
    /// once per health poll) -- armed the moment health leaves `clientUnsupported`/degrading and
    /// disarmed the moment it recovers to `.smooth`, so a sustained rough patch announces itself
    /// exactly once instead of re-toasting on every `ReportHealth` tick.
    private func handleHealthChange(_ newHealth: FfiClientHealth?) {
        switch newHealth {
        case .decodeDegrading, .presentationDegrading:
            guard !didFireUnstableToastForCurrentEpisode else { return }
            didFireUnstableToastForCurrentEpisode = true
            presentToast(
                systemImage: "wifi.exclamationmark",
                message: "Connection is unstable. Bitrate reduced to keep latency low."
            )
        case .smooth:
            didFireUnstableToastForCurrentEpisode = false
        default:
            break
        }
    }

    private func presentToast(systemImage: String, message: String) {
        let id = UUID().uuidString
        toasts.append(HudToast(id: id, systemImage: systemImage, message: message))
    }

    private func dismissToast(id: String) {
        toasts.removeAll { $0.id == id }
    }

    // MARK: - Keyboard (UI-parity item 7)

    /// An invisible, zero-size button whose only job is to own the Escape keyboard shortcut while
    /// mounted. A `Button` (not a raw event monitor) so it participates in SwiftUI's normal
    /// responder/shortcut precedence the same way every other shortcut in this view already does.
    private var escapeTrap: some View {
        Button("", action: handleEscape)
            .keyboardShortcut(.escape, modifiers: [])
            .buttonStyle(.plain)
            .frame(width: 0, height: 0)
            .opacity(0)
            .accessibilityHidden(true)
    }

    /// Escape closes an open shelf and does nothing else. It must never release input capture
    /// (user, 2026-09-07) and never end the session: while captured, Escape belongs to the game,
    /// and `InputCapture`'s capture-time monitor forwards it there. The release gesture is
    /// ⌃⌥⇧Z, which works precisely because it is a chord no game binds.
    private func handleEscape() {
        guard isExpanded else { return }
        endPadCapture()
        isExpanded = false
        noteActivity()
    }

    private var tabStepTrap: some View {
        Group {
            Button("", action: { stepTab(by: -1) })
                .keyboardShortcut(.leftArrow, modifiers: [])
            Button("", action: { stepTab(by: 1) })
                .keyboardShortcut(.rightArrow, modifiers: [])
        }
        .buttonStyle(.plain)
        .frame(width: 0, height: 0)
        .opacity(0)
        .accessibilityHidden(true)
    }

    /// UI-parity item 3: the NOT-captured half of ⌃⌥⇧Q/⌃⌥⇧Z/⇧S -- see `chordTrap`'s mount-site
    /// comment in `body` for why the captured case needs a second, independent home in
    /// `InputCapture` (`wireChordCallbacks()` below).
    private var chordTrap: some View {
        Group {
            Button("", action: handleSummonChord)
                .keyboardShortcut("q", modifiers: [.control, .option, .shift])
            Button("", action: handleReleaseChord)
                .keyboardShortcut("z", modifiers: [.control, .option, .shift])
            Button("", action: openPerformanceTab)
                .keyboardShortcut("s", modifiers: [.shift])
        }
        .buttonStyle(.plain)
        .frame(width: 0, height: 0)
        .opacity(0)
        .accessibilityHidden(true)
    }

    /// ⌃⌥⇧Q, not captured: the core releases what is held and says to open the HUD, which
    /// `onSummonChordTriggered` (wired below) then does.
    private func handleSummonChord() {
        media.inputCapture.summonHud()
    }

    /// Open the shelf for a summon. The core has already released capture.
    private func openShelfForSummon() {
        isExpanded = true
        isRevealed = true
        cancelIdleTimer()
        noteActivity()
    }

    /// ⌃⌥⇧Z: release capture only -- does not touch the shelf either way.
    private func handleReleaseChord() {
        guard media.captured else { return }
        media.inputCapture.releaseCapture()
    }

    /// ⇧S: open the Performance tab (the mock's `openShelf('stats')`).
    private func openPerformanceTab() {
        selectedTab = .performance
        isExpanded = true
        isRevealed = true
        cancelIdleTimer()
        noteActivity()
    }

    /// UI-parity item 3, captured case: `InputCapture`'s own capture-time key monitor (active only
    /// while `media.captured`, installed alongside its existing Escape handling) intercepts these
    /// three chords BEFORE anything is forwarded to the host -- "the host never sees the chord" is
    /// the whole point, and while captured this view's own `chordTrap` `Button`s never see the
    /// keys at all (`InputForwardingPolicy` routes captured keyboard input through the low-level
    /// `NSEvent` monitor, not SwiftUI's responder chain). Installed once per `onAppear`, same
    /// convention as `wireGamepadChord()`.
    private func wireChordCallbacks() {
        media.inputCapture.onSummonChordTriggered = {
            DispatchQueue.main.async { openShelfForSummon() }
        }
        media.inputCapture.onReleaseChordTriggered = {
            // `InputCapture` has already released capture itself by the time this fires -- this
            // callback exists only so a future need (e.g. an accessibility announcement) has a
            // hook; there is nothing left for this view to do for a release-only chord.
        }
        media.inputCapture.onPerformanceChordTriggered = {
            DispatchQueue.main.async { openPerformanceTab() }
        }
    }

    private func stepTab(by delta: Int) {
        let tabs = Tab.allCases
        guard let current = tabs.firstIndex(of: selectedTab) else { return }
        let next = (current + delta + tabs.count) % tabs.count
        selectedTab = tabs[next]
        noteActivity()
    }

    // MARK: - Gamepad chord (NCR-16 part 2)

    /// Wires the reserved hold-Menu-500ms chord (`GamepadCapture`'s doc comment has the full
    /// design): summon on trigger, cycle tabs while captured, dismiss on B/Menu. Installed once,
    /// from `onAppear` -- `GamepadCapture` itself is a plain (non-`ObservableObject`) class owned
    /// by `MediaSessionController`, so these closures are the only link between it and this view.
    private func wireGamepadChord() {
        media.gamepadCapture.onShelfChordTriggered = {
            DispatchQueue.main.async { beginPadCapture() }
        }
        media.gamepadCapture.onShelfMove = { direction in
            DispatchQueue.main.async {
                stepTab(by: direction == .next ? 1 : -1)
            }
        }
        media.gamepadCapture.onShelfDismiss = {
            DispatchQueue.main.async { endPadCapture() }
        }
    }

    /// The pad summoned the shelf: expand it, take over pad input, and release whatever the host
    /// still believes is held -- the task's explicit requirement ("the policy's held-input
    /// release burst should fire when the shelf takes the pad"), since gameplay forwarding is
    /// about to pause mid-press with no guarantee the player's thumbs were neutral at that
    /// instant.
    private func beginPadCapture() {
        isExpanded = true
        isRevealed = true
        isPadCapturingInput = true
        media.gamepadCapture.isShelfCapturingInput = true
        cancelIdleTimer()
        app.focusLost()
    }

    /// Hand the pad back to gameplay. Safe to call when not capturing (e.g. `onDisappear` on a
    /// shelf that was never pad-summoned this session) -- both sides are idempotent no-ops then.
    private func endPadCapture() {
        guard isPadCapturingInput else { return }
        isPadCapturingInput = false
        media.gamepadCapture.isShelfCapturingInput = false
        isExpanded = false
        scheduleAutoHide()
    }

    /// Captured or not, at least the collapsed pill stays reachable: while captured there is no
    /// cursor feedback to notice a fully-hidden shelf with, and while idle+collapsed a fully
    /// invisible pill could not be found again except via the keyboard shortcut.
    private var shouldShow: Bool { isRevealed || isExpanded || media.captured }

    // MARK: - Dock geometry (UI-parity item 1)

    /// `SessionShelf.Dock` and `HudDockLayout.HudDock` share the same 4 raw values
    /// (top/bottom/leading/trailing) by construction -- this just crosses the type boundary so the
    /// pure, unit-tested geometry helper can be reused without duplicating its rules here.
    private var hudDock: HudDock { HudDock(rawValue: dock.rawValue) ?? .bottom }

    /// Both resting and expanded HUDs meet the selected content edge. A codec banner owns
    /// its top strip, so top docking reserves only that actual occupied space.
    private var edgeTopPadding: CGFloat { dock == .top ? topBannerInset : 0 }
    private var edgeBottomPadding: CGFloat { 0 }
    private var edgeLeadingPadding: CGFloat { 0 }
    private var edgeTrailingPadding: CGFloat { 0 }

    // MARK: - Telemetry (UI-parity item 1)

    private var currentSession: FfiActiveSession? { app.state.session }
    private var currentHealth: FfiStreamHealth? { currentSession?.streamHealth }

    private var signalBars: Int {
        SignalQuality.bars(
            health: currentHealth?.health.map(signalQualityHealthClass),
            packetsLost: currentHealth?.packetsLost,
            freezeCount: currentHealth?.freezeCount
        )
    }

    private func signalQualityHealthClass(_ health: FfiClientHealth) -> SignalQualityHealthClass {
        switch health {
        case .smooth: return .smooth
        case .decodeDegrading: return .decodeDegrading
        case .presentationDegrading: return .presentationDegrading
        case .backgroundedOrHidden: return .backgroundedOrHidden
        case .clientUnsupported: return .clientUnsupported
        }
    }

    /// See `HudMetrics.derivedFps(presentIntervalP50Ms:)`'s doc comment: a documented
    /// approximation of web's dedicated cadence-tracker fps, not the same estimator.
    private var derivedFpsText: String {
        guard let fps = HudMetrics.derivedFps(presentIntervalP50Ms: currentHealth?.presentIntervalMs?.p50) else {
            return "—"
        }
        return String(format: "%.0f", fps)
    }

    private var currentAppName: String? {
        guard let session = currentSession else { return nil }
        return app.apps.first(where: { $0.id == session.appId })?.name
    }

    private var codecChipText: String? {
        switch currentSession?.stream?.codec {
        case .h264: return "H264"
        case .h265: return "H265"
        case .av1: return "AV1"
        case nil: return nil
        }
    }

    // MARK: - Composition (D1/D2/D3: one container, a bar row, then the shelf)

    /// One glass surface: the bar remains at the selected edge and the panel opens inward.
    private var hud: some View {
        Group {
            if dock.isHorizontalEdge {
                VStack(spacing: 0) {
                    if dock == .bottom { shelfSection }
                    barRow
                    if dock == .top { shelfSection }
                }
                .frame(maxWidth: isExpanded ? .infinity : nil)
            } else if HudDockLayout.renderOrder(for: hudDock).first == .shelf {
                HStack(spacing: 0) {
                    shelfSection
                    barRow
                }
                .frame(maxHeight: isExpanded ? .infinity : nil)
            } else {
                HStack(spacing: 0) {
                    barRow
                    shelfSection
                }
                .frame(maxHeight: isExpanded ? .infinity : nil)
            }
        }
        .foregroundStyle(.primary)
        // One glass fill for the bar and the shelf together (the reference paints `.hud`, not its
        // two children) — and no corner radius at all once open, because it meets every edge.
        .hudGlassBackground(radii: HudDockLayout.cornerRadii(for: hudDock, open: isExpanded), open: isExpanded)
        .quasarAnimation(HudMotion.radius, reduceMotion: reduceMotion, value: dock)
        // `.contain`, never `.combine`: combining folded every button in the bar into one
        // unreadable element, which is why the shipped build's accessibility tree had no Exit,
        // capture, fullscreen or chevron control in it.
        .accessibilityElement(children: .contain)
        .accessibilityLabel(hudAccessibilityLabel)
        .accessibilityFocused($pillHasAccessibilityFocus)
        .contextMenu { dockMenu }
    }

    /// The shelf half: nothing at all while collapsed (the reference's `height:0`), otherwise a
    /// hairline rule and the active pane at the dock's fixed depth.
    @ViewBuilder
    private var shelfSection: some View {
        if isExpanded {
            Divider()
            if dock.isHorizontalEdge {
                // Top-aligned: a pane taller than the frame loses its bottom (and scrolls), never its
                // first line. Centre alignment cropped both ends of the Performance pane.
                tabContent
                    .frame(maxWidth: .infinity)
                    .frame(height: min(Self.shelfDepthHorizontal, viewport.height * 0.5), alignment: .top)
                    .clipped()
            } else {
                tabContent
                    .frame(width: min(Self.shelfDepthVertical, max(180, viewport.width - Self.barWidthVertical)))
                    .frame(maxHeight: .infinity)
            }
        }
    }

    // MARK: - The bar (D4/D5)

    /// `.hud-bar`: `height:36px;padding:0 14px;gap:12px` on a horizontal dock,
    /// `width:39px;padding:14px 0;gap:11px` on a vertical one.
    private var barRow: some View {
        Group {
            if dock.isHorizontalEdge {
                HStack(spacing: QuasarSpacing.s3) { barContent }
                    .padding(.horizontal, 14)
                    .frame(height: Self.pillHeight)
                    .frame(maxWidth: isExpanded ? .infinity : nil)
                    // `body[data-axis="h"].hud-open .title{position:absolute;left:50%}` — once the
                    // bar spans the whole edge the title centres on it instead of trailing the
                    // metrics. Not hit-testable, so it never shadows the cluster underneath.

            } else {
                VStack(spacing: 10) {
                    if settings.hudShowSignal { SignalGlyph(filled: signalBars) }
                    if settings.hudShowFrameRate { telemetryChip(value: derivedFpsText, unit: "fps", tint: .primary) }
                    if isExpanded {
                        ForEach(Tab.allCases) { tabIconButton($0) }
                        Spacer(minLength: 16)
                        dockPositionMenu
                    }
                    captureToggleButton
                    fullScreenButton
                    chevronButton
                    Divider().frame(width: 32).padding(.vertical, 4)
                    exitButton
                }
                    .padding(.vertical, 10)
                    .frame(width: Self.barWidthVertical)
                    .frame(maxHeight: isExpanded ? .infinity : nil)
            }
        }
        .contentShape(Rectangle())
        // Clicking the bar itself summons the shelf, the same affordance the collapsed pill used
        // to be. A gesture, not a Button, so it adds nothing to the accessibility tree — the
        // chevron is the labelled, keyboard-reachable way in.
        .onTapGesture {
            guard !isExpanded else { return }
            isExpanded = true
            noteActivity()
        }
    }

    @ViewBuilder
    private var barContent: some View {
        if isSwapping {
            // `body.swapping .hud-bar>*:not(.swapping){display:none}` — while swapping the bar IS
            // the spinner; nothing else in it shows.
            swappingBarContent
        } else {
            if settings.hudShowSignal {
                SignalGlyph(filled: signalBars)
            }
            metricsGroup
            // `.sep` + `.title`. The separator has nothing left to divide once the title centres
            // (`body[data-axis="h"].hud-open .hud-bar .sep{display:none}`), and a vertical dock
            // hides the title outright (`body[data-axis="v"] .title{display:none}`).
            if dock.isHorizontalEdge {
                if !isExpanded && viewport.width >= 900 {
                    barSeparator
                    if let name = currentAppName { titleText(name) }
                }
            } else {
                barSeparator
            }
            padCaptureIndicator
            // `margin-left:auto` on the cluster only matters once the bar spans the whole edge.
            // At rest the reference pill hugs its content (`width: var(--hud-w, auto)`), so a
            // greedy spacer here is what stretched the collapsed pill across the whole window.
            if isExpanded { Spacer(minLength: 8) }
            rightCluster
        }
    }

    /// `.hud-bar .sep` — 1×16 on a horizontal dock, 16×1 on a vertical one.
    private var barSeparator: some View {
        Rectangle()
            .fill(QuasarTheme.Line.hairline)
            .frame(
                width: dock.isHorizontalEdge ? 1 : 16,
                height: dock.isHorizontalEdge ? 16 : 1
            )
            .accessibilityHidden(true)
    }

    private func titleText(_ name: String) -> some View {
        Text(name)
            .font(.quasarUI(size: QuasarTypeScale.sm, weight: .semibold, relativeTo: .footnote))
            .foregroundStyle(.primary)
            .lineLimit(1)
            .truncationMode(.tail)
            .frame(maxWidth: 210, alignment: .leading)
    }

    @ViewBuilder
    private var centredTitle: some View {
        if isExpanded, !isSwapping, dock.isHorizontalEdge, let name = currentAppName {
            titleText(name)
                .allowsHitTesting(false)
        }
    }

    /// `.metrics`: the live fps readout always, then latency + bitrate + the codec chip **only
    /// while open** — the reference marks those three `.open-only` (D5). The previous build showed
    /// latency/bitrate/codec in a row of their own inside the shelf header instead, which is why
    /// they read as a stray metrics line at the far left of the panel.
    private var metricsGroup: some View {
        let layout = dock.isHorizontalEdge
            ? AnyLayout(HStackLayout(alignment: .center, spacing: 14))
            : AnyLayout(VStackLayout(alignment: .center, spacing: 10))
        return layout {
            if settings.hudShowFrameRate {
                telemetryChip(value: derivedFpsText, unit: "fps", tint: QuasarTheme.State.success.text)
            }
            // A vertical dock's bar is a 39pt column (`.hud-bar{width:39px}`). "10.0 Mb/s" cannot
            // fit that and wrapped into "10 Mb/ .0 s" -- so the chips that need horizontal room
            // are horizontal-dock only, the same way the reference drops the title there
            // (`body[data-axis="v"] .title{display:none}`). Signal and frame rate still fit and
            // stay. The values remain reachable in the Performance pane either way.
            if isExpanded, dock.isHorizontalEdge, viewport.width >= 1100 {
                if let latencyText {
                    telemetryChip(value: latencyText, unit: "ms", tint: QuasarTheme.State.info.text)
                }
                if let bitrateText {
                    telemetryChip(value: bitrateText, unit: "Mb/s", tint: QuasarTheme.textPrimary)
                }
                if let codecChipText {
                    Text(codecChipText)
                        .font(.quasarMono(size: 12, weight: .medium, relativeTo: .caption2))
                        .foregroundStyle(.secondary)
                        .padding(.horizontal, 6)
                        .padding(.vertical, 2)
                        .background(Capsule().fill(QuasarTheme.inputFill))
                }
                summonHint
            }
        }
        .accessibilityElement(children: .combine)
        .accessibilityLabel(metricsAccessibilityLabel)
    }

    /// The reference bar's `.summon` hint: the chord that summons this HUD, printed as keycap
    /// chips beside the metrics. It earns its space because the chord is the only route back to
    /// the HUD once input is captured -- a player who cannot find it has no way to end a session
    /// except quitting the app, which is exactly the hole this build shipped with.
    @ViewBuilder
    private var summonHint: some View {
        if dock.isHorizontalEdge {
            HStack(spacing: 4) {
                Text("Menu")
                    .font(.quasarUI(size: 12, relativeTo: .caption2))
                    .foregroundStyle(QuasarTheme.textQuaternary)
                ForEach(["\u{2303}", "\u{2325}", "\u{21E7}", "Q"], id: \.self) { cap in
                    Text(cap)
                        .font(.quasarMono(size: 12, weight: .medium, relativeTo: .caption2))
                        .foregroundStyle(.secondary)
                        .padding(.horizontal, 5)
                        .padding(.vertical, 1)
                        .background(
                            RoundedRectangle(cornerRadius: QuasarRadius.control)
                                .fill(QuasarTheme.inputFill)
                                .overlay(
                                    RoundedRectangle(cornerRadius: QuasarRadius.control)
                                        .stroke(QuasarTheme.Line.strong, lineWidth: 1)
                                )
                        )
                }
            }
            .accessibilityElement(children: .ignore)
            .accessibilityLabel("Summon the session HUD with Control Option Shift Q")
        }
    }

    /// UI-parity item 4: mirrors the mock's `.swapping` div -- a spinner and "Switching to
    /// <name>…", nothing else in the bar while it shows.
    private var swappingBarContent: some View {
        HStack(spacing: QuasarSpacing.s2) {
            ProgressView().controlSize(.small)
            Text("Switching to \(swapTargetName ?? "the app")…")
                .font(.quasarUI(size: QuasarTypeScale.sm, relativeTo: .footnote))
                .foregroundStyle(.secondary)
        }
        .accessibilityElement(children: .combine)
        .accessibilityLabel("Switching to \(swapTargetName ?? "the app")")
    }

    private var hudAccessibilityLabel: String {
        var parts = ["Session HUD"]
        if let name = currentAppName { parts.append(name) }
        if media.captured { parts.append("input captured") }
        return parts.joined(separator: ", ")
    }

    private var metricsAccessibilityLabel: String {
        var parts: [String] = []
        if settings.hudShowSignal { parts.append(SignalGlyph.accessibilityDescription(filled: signalBars)) }
        if settings.hudShowFrameRate { parts.append("\(derivedFpsText) frames per second") }
        if isExpanded {
            if let latencyText { parts.append("\(latencyText) milliseconds latency") }
            if let bitrateText { parts.append("\(bitrateText) megabits per second") }
            if let codecChipText { parts.append("\(codecChipText) codec") }
        }
        return parts.joined(separator: ", ")
    }

    // MARK: - The bar's right cluster (D1)

    /// `.hud-ctl`: `margin-left:auto` (a column with `margin-top:auto` when vertical), `gap:5px` —
    /// the open-only tab icons, a rule, the direct actions, a rule, the chevron, then Exit behind
    /// its 12pt safety gap. This is what the shipped build was missing entirely.
    private var rightCluster: some View {
        let layout = dock.isHorizontalEdge
            ? AnyLayout(HStackLayout(alignment: .center, spacing: 5))
            : AnyLayout(VStackLayout(alignment: .center, spacing: 5))
        return layout {
            if isExpanded {
                ForEach(Tab.allCases) { tab in
                    tabIconButton(tab)
                }
                dockPositionMenu
                clusterDivider
            }
            captureToggleButton
            fullScreenButton
            clusterDivider
            chevronButton
            // "the 12px safety gap" (`body[data-axis="h"] .ib.danger{margin-left:12px}`): a
            // fumbled fullscreen/chevron click must not land on Exit.
            Spacer(minLength: Self.exitSafetyGap).fixedSize()
            exitButton
        }
    }

    /// `.hud-ctl .div` — 1×18 between groups of icon buttons, 18×1 on a vertical dock.
    private var clusterDivider: some View {
        Rectangle()
            .fill(QuasarTheme.Line.hairline)
            .frame(
                width: dock.isHorizontalEdge ? 1 : 18,
                height: dock.isHorizontalEdge ? 18 : 1
            )
            .accessibilityHidden(true)
    }

    /// `.ib[data-tab]`: 28pt, circular, **icon only** — never the text label the previous build
    /// rendered inline in the bar. Selected wears `--accent-soft-2`
    /// (`.ib[aria-selected="true"]{background:var(--accent-soft-2)}`). Pressing the active tab
    /// again collapses, matching `openShelf()`'s "an icon press is always reversible".
    private func tabIconButton(_ tab: Tab) -> some View {
        let isActive = isExpanded && selectedTab == tab
        return Button {
            if isActive {
                collapseShelf()
            } else {
                selectedTab = tab
                isExpanded = true
            }
            noteActivity()
        } label: {
            VStack(spacing: 3) {
                Image(systemName: tab.systemImage).font(.system(size: 15))
            }
            .frame(width: 36, height: 36)
            .contentShape(RoundedRectangle(cornerRadius: 8))
        }
        .buttonStyle(.plain)
        .foregroundStyle(.primary)
        .background(RoundedRectangle(cornerRadius: 8).fill(isActive ? QuasarTheme.Accent.soft2 : .clear))
        .overlay(RoundedRectangle(cornerRadius: 8).stroke(isActive ? QuasarTheme.Accent.soft2 : .clear, lineWidth: 1))
        // The SF Symbol's own implicit name would otherwise be read ahead of the title.
        .help(tab.title)
        .accessibilityLabel(tab.title)
        .accessibilityAddTraits(isActive ? [.isSelected] : [])
        .focused($focusedTab, equals: tab)
    }

    private var captureToggleButton: some View {
        Button {
            if media.captured {
                media.inputCapture.releaseCapture()
            } else {
                media.inputCapture.enterCapture()
            }
            noteActivity()
        } label: {
            Image(systemName: HudIcon.capture)
                .font(.system(size: 15))
                .frame(width: 36, height: 36)
                .contentShape(RoundedRectangle(cornerRadius: 8))
        }
        .buttonStyle(.plain)
        .foregroundStyle(.primary)
        .background(
            RoundedRectangle(cornerRadius: 8).fill(media.captured ? QuasarTheme.Accent.soft : .clear)
        )
        .overlay(
            RoundedRectangle(cornerRadius: 8).stroke(media.captured ? QuasarTheme.Accent.soft2 : .clear, lineWidth: 1)
        )
        .help(media.captured ? "Release input capture" : "Capture input")
        .accessibilityLabel(media.captured ? "Release input capture" : "Capture input")
    }

    /// The reference's `.ib` fullscreen toggle, which the shipped build only exposed as a bordered
    /// button buried in the Games pane.
    private var fullScreenButton: some View {
        Button {
            onToggleFullScreen()
            noteActivity()
        } label: {
            Image(systemName: HudIcon.fullscreen)
                .font(.system(size: 15))
                .frame(width: 36, height: 36)
                .contentShape(RoundedRectangle(cornerRadius: 8))
        }
        .buttonStyle(.plain)
        .foregroundStyle(.secondary)
        .help(isFullScreen ? "Exit full screen" : "Full screen")
        .accessibilityLabel(isFullScreen ? "Exit full screen" : "Full screen")
    }

    /// Danger-styled at rest, not only on hover — matches web's `.ib.danger` treatment for Exit
    /// (UI-parity item 1: "always, not just on hover"). Ends the session through the same
    /// `AppState.endSession()` every other in-app Stop uses -- except while the launch loader is
    /// showing (ACC-143), when it cancels the launch instead (`HudPowerAction`).
    private var exitButton: some View {
        Button(role: .destructive) {
            switch powerAction {
            case .cancelLaunch, .leaveResuming: app.cancelLaunch()
            case .endSession: app.endSession()
            }
        } label: {
            Image(systemName: HudIcon.exit)
                .font(.system(size: 15))
                .frame(width: 36, height: 36)
                .contentShape(RoundedRectangle(cornerRadius: 8))
        }
        .buttonStyle(.plain)
        .foregroundStyle(QuasarTheme.State.danger.text)
        .background(RoundedRectangle(cornerRadius: 8).fill(Color.red.opacity(0.14)))
        .overlay(RoundedRectangle(cornerRadius: 8).stroke(Color.red.opacity(0.25), lineWidth: 1))
        // A discoverable, explicit shortcut for ending the session now that Escape no longer
        // does it (UI-parity item 7) — ⌘. is macOS's idiomatic "stop" gesture (Xcode's Stop
        // button, Mail's send-cancel, etc.), and nothing in this shell claimed it before.
        .keyboardShortcut(".", modifiers: [.command])
        .help(powerAction.label)
        .accessibilityLabel(powerAction.label)
        .accessibilityHint(powerAction.hint)
    }

    /// `.ib.chev`, rotated by `HudDockLayout.chevronDegrees(for:open:)` — the one control that
    /// both opens and closes the shelf.
    private var chevronButton: some View {
        Button {
            if isExpanded {
                collapseShelf()
            } else {
                isExpanded = true
            }
            noteActivity()
        } label: {
            Image(systemName: HudIcon.chevron)
                .font(.system(size: 15))
                .rotationEffect(.degrees(HudDockLayout.chevronDegrees(for: hudDock, open: isExpanded)))
                .frame(width: 36, height: 36)
                .contentShape(RoundedRectangle(cornerRadius: 8))
        }
        .buttonStyle(.plain)
        .foregroundStyle(.secondary)
        .help(isExpanded ? "Collapse session HUD" : "Expand session HUD")
        .accessibilityLabel(isExpanded ? "Collapse session HUD" : "Expand session HUD")
    }

    private func collapseShelf() {
        endPadCapture()
        isExpanded = false
    }

    /// Visible while the pad chord has taken over input (NCR-16 part 2's explicit "visible
    /// 'controller captured by HUD' indicator" requirement) -- distinct from `media.captured`'s
    /// existing keyboard/mouse capture messaging in the pill, since these are two different
    /// capture states that can be true independently.
    ///
    /// Lives in the bar itself now that the bar is always present. A vertical dock's bar is 39pt
    /// wide, so there the indicator drops to its glyph alone — the spoken label is unchanged.
    @ViewBuilder
    private var padCaptureIndicator: some View {
        if isPadCapturingInput {
            HStack(spacing: 6) {
                Image(systemName: "gamecontroller.fill")
                if dock.isHorizontalEdge {
                    Text("Controller captured by HUD — B to release")
                        .font(.quasarUI(size: 12, weight: .semibold, relativeTo: .caption2))
                }
            }
            .padding(.horizontal, dock.isHorizontalEdge ? QuasarSpacing.s3 : QuasarSpacing.s2)
            .padding(.vertical, QuasarSpacing.s1)
            .foregroundStyle(QuasarTheme.Accent.text)
            .background(Capsule().fill(QuasarTheme.Accent.soft))
            .overlay(Capsule().stroke(QuasarTheme.Accent.soft2, lineWidth: 1))
            .accessibilityElement(children: .combine)
            .accessibilityLabel("Controller captured by the session HUD")
            .accessibilityHint("Press B on the controller, or Menu again, to release it back to the game.")
        }
    }

    // MARK: - Shelf telemetry sources

    private func telemetryChip(value: String, unit: String, tint: Color) -> some View {
        HStack(alignment: .firstTextBaseline, spacing: 2) {
            Text(value)
                .font(.quasarMono(size: QuasarTypeScale.sm, weight: .semibold, relativeTo: .footnote))
                .foregroundStyle(tint)
            Text(unit)
                .font(.quasarUI(size: 12, relativeTo: .caption2))
                .foregroundStyle(.secondary)
        }
    }

    private var latencyText: String? {
        currentHealth?.inputRttP50Ms.map { String(format: "%.0f", $0) }
    }

    private var bitrateText: String? {
        guard let kbps = currentSession?.stream?.bitrateKbps else { return nil }
        return String(format: "%.1f", Double(kbps) / 1000)
    }

    @ViewBuilder
    private var tabContent: some View {
        switch selectedTab {
        case .games:
            gamesTab
        case .controller:
            controllerTab
        case .performance:
            performanceTab
        }
    }

    private var dockMenu: some View {
        ForEach(Dock.allCases) { candidate in
            Button {
                dockRaw = candidate.rawValue
            } label: {
                if dock == candidate {
                    Label("Dock \(candidate.label)", systemImage: "checkmark")
                } else {
                    Text("Dock \(candidate.label)")
                }
            }
        }
    }

    /// NCR-16 audit finding: the 4 dock positions were reachable only through `.contextMenu`
    /// (right-click / VoiceOver's rotor "show context menu" gesture), with no Tab-reachable path.
    /// `Menu` — unlike `contextMenu` — *is* a normal, focusable, Return/Space-activatable control,
    /// so this is the same `dockMenu` content in a form a keyboard-only player can actually reach.
    /// The context menus on the pill/shelf stay too, as a faster mouse-driven shortcut.
    private var dockPositionMenu: some View {
        Menu {
            dockMenu
        } label: {
            Image(systemName: HudIcon.dockPosition)
                .font(.system(size: 15))
                .frame(width: 36, height: 36)
        }
        .menuIndicator(.hidden)
        .fixedSize()
        .menuStyle(.button)
        .buttonStyle(.plain)
        .foregroundStyle(.secondary)
        .accessibilityLabel("Dock position")
        .accessibilityValue(dock.label)
        .accessibilityHint("Opens a menu to choose which screen edge the session HUD docks to.")
    }

    // MARK: - Games tab (UI-parity item 3)

    private var gamesTab: some View {
        let isSwapping = app.state.session?.phase == .swapping
        return ScrollView(dock.isHorizontalEdge ? .horizontal : .vertical) {
            VStack(alignment: .leading, spacing: dock.isHorizontalEdge ? 6 : 12) {
                Text("Choose another game.").font(.headline)
                if isSwapping { Label("Switching game…", systemImage: "arrow.triangle.2.circlepath") }
                let layout = dock.isHorizontalEdge
                    ? AnyLayout(HStackLayout(alignment: .top, spacing: 12))
                    : AnyLayout(VStackLayout(alignment: .leading, spacing: 12))
                layout {
                    ForEach(sortedGameTiles) { candidate in
                        GameTile(app: candidate, isPlaying: candidate.id == app.state.session?.appId,
                                 isBusy: isSwapping, isSelected: selectedGameId == candidate.id,
                                 onSelect: { selectedGameId = candidate.id },
                                 onSwitch: { app.swapApp(appId: candidate.id) })
                    }
                }
            }.padding(10)
        }
    }

    /// The running app first (it gets the PLAYING badge + glow), the rest in their existing
    /// library order — same rule as web's "currently-running tile is sorted first".
    private var sortedGameTiles: [LibraryApp] {
        guard let currentId = app.state.session?.appId else { return app.apps }
        var apps = app.apps
        if let index = apps.firstIndex(where: { $0.id == currentId }) {
            let current = apps.remove(at: index)
            apps.insert(current, at: 0)
        }
        return apps
    }

    // MARK: - Controller & input tab (UI-parity item 4/9)

    private var controllerTab: some View {
        ScrollView(dock.isHorizontalEdge ? .horizontal : .vertical) {
            let layout = dock.isHorizontalEdge
                ? AnyLayout(HStackLayout(alignment: .top, spacing: 12))
                : AnyLayout(VStackLayout(alignment: .leading, spacing: 12))
            layout {
                inputSection { keyboardControls }
                inputSection { shortcutControls }
                inputSection { microphoneControls }
                inputSection { gamepadControls }
            }
            .padding(10)
        }
    }

    @ViewBuilder
    private func inputSection<Content: View>(@ViewBuilder content: () -> Content) -> some View {
        if dock.isHorizontalEdge {
            ScrollView(.vertical) {
                content().frame(maxWidth: .infinity, alignment: .leading)
            }
            .frame(width: max(240, (viewport.width - 56) / 4), height: 124, alignment: .topLeading)
        } else {
            content().frame(maxWidth: .infinity, alignment: .leading)
        }
    }

    private var keyboardControls: some View {
        VStack(alignment: .leading, spacing: 8) {
                Text("Keyboard & Mouse").font(.headline)
                HStack {
                    Text(media.captured ? "Input captured" : "Input not captured")
                        .font(.quasarUI(size: QuasarTypeScale.sm, weight: .semibold, relativeTo: .callout))
                    Spacer()
                    Button(media.captured ? "Release" : "Capture") {
                        if media.captured {
                            media.inputCapture.releaseCapture()
                        } else {
                            media.inputCapture.enterCapture()
                        }
                    }
                    .buttonStyle(.bordered)
                    .tint(.primary)
                }
                Button("Reset keys & buttons") { app.focusLost() }
                    .buttonStyle(.bordered)
                    .tint(.primary)
                    .accessibilityHint("Tells the host to release every key, mouse button, and pad input it may still believe is held down.")

        }
    }

    private var shortcutControls: some View {
        VStack(alignment: .leading, spacing: 8) {
                Text("Shortcuts").font(.headline)
                HStack {
                    colLabel("Release capture")
                    Spacer()
                    HStack(spacing: 4) {
                        ForEach(["\u{2303}", "\u{2325}", "\u{21E7}", "Z"], id: \.self) { cap in
                            Text(cap)
                                .font(.quasarMono(size: 12, weight: .medium, relativeTo: .caption))
                                .foregroundStyle(.secondary)
                                .padding(.horizontal, 6)
                                .padding(.vertical, 2)
                                .background(
                                    RoundedRectangle(cornerRadius: QuasarRadius.control)
                                        .fill(QuasarTheme.inputFill)
                                        .overlay(
                                            RoundedRectangle(cornerRadius: QuasarRadius.control)
                                                .stroke(QuasarTheme.Line.strong, lineWidth: 1)
                                        )
                                )
                        }
                    }
                    .accessibilityElement(children: .ignore)
                    .accessibilityLabel("Control Option Shift Z")
                }

                VStack(alignment: .leading, spacing: 4) {
                    colLabel("Esc key")
                    Text(escapeExplanation)
                        .font(.quasarUI(size: QuasarTypeScale.sm, relativeTo: .footnote))
                        .foregroundStyle(.secondary)
                }
                // The reference's `Release capture ⌃⌥⇧Z` row. Always shown, never conditional:
                // this chord is the ONLY way to release capture (Escape belongs to the game), so
                // a player who has not memorised it must be able to find it here.
                HStack {
                    colLabel("Mouse look")
                    Spacer()
                    Text(media.captured ? "Available" : "Not captured")
                        .font(.quasarUI(size: QuasarTypeScale.sm, relativeTo: .footnote))
                        .foregroundStyle(media.captured ? QuasarTheme.State.success.text : Color.secondary)
                }
                .accessibilityElement(children: .combine)

        }
    }

    private var microphoneControls: some View {
        VStack(alignment: .leading, spacing: 8) {
                Text("Microphone").font(.headline)
                Toggle("Use microphone", isOn: microphoneBinding)
                    .toggleStyle(.switch)
                    .disabled(!microphoneAvailable)
                    .accessibilityHint(
                        microphoneAvailable
                            ? ""
                            : "Unavailable -- the microphone this session was using was unplugged, "
                                + "most likely. Reconnect it, or choose a different device in "
                                + "Settings, then turn this back on -- it does not resume on its own."
                    )
                if !microphoneAvailable {
                    // Visible caption for a sighted player scanning the shelf; VoiceOver already has
                    // the same information on the Toggle above, so this does not repeat it.
                    Text("The microphone this session was using is unavailable right now.")
                        .font(.quasarUI(size: 12, relativeTo: .caption))
                        .foregroundStyle(.secondary)
                        .accessibilityHidden(true)
                }

        }
    }

    private var gamepadControls: some View {
        VStack(alignment: .leading, spacing: 8) {
                Text("Controller").font(.headline)
                if GamepadCapture.connectedCount > 0 {
                    Divider()
                    VStack(alignment: .leading, spacing: 2) {
                        colLabel("Connected")
                        ForEach(Array(GamepadCapture.probeControllers().enumerated()), id: \.offset) { _, info in
                            // Web shows the raw, cleaned-up product id (`shortGamepadLabel`);
                            // Photon's `FfiControllerInfo.kind` is a coarser product-category
                            // string, not a raw device id, so this is a readability pass over
                            // what Photon already has, not the same field — see
                            // `HudMetrics.prettifiedControllerKind`'s doc comment.
                            Text(HudMetrics.prettifiedControllerKind(info.kind))
                                .font(.quasarMono(size: 12, relativeTo: .caption2))
                                .foregroundStyle(.primary)
                        }
                    }
                    // NCR-16 audit finding: grouped the same way LatencyHUD.section(_:) groups its
                    // rows -- one container element under the "Controllers" heading, not N unrelated
                    // fragments.
                    .accessibilityElement(children: .contain)
                    .accessibilityLabel("Connected controllers")
                } else {
                    Text("No controller connected")
                        .font(.quasarUI(size: 12, relativeTo: .caption))
                        .foregroundStyle(.secondary)
                }
        }
    }

    /// `.col-lb` in web: uppercase, tracked, tertiary-toned section labels.
    private func colLabel(_ title: String) -> some View {
        Text(title.uppercased())
            .font(.quasarUI(size: 12, weight: .bold, relativeTo: .caption2))
            .tracking(1)
            .foregroundStyle(.secondary)
            .accessibilityAddTraits(.isHeader)
    }

    /// Native's own one-or-two-sentence Escape/release explanation (gap report §4: do not port
    /// web's browser-Pointer-Lock-API decision tree — there is no "insecure context" or
    /// "certificate untrusted" story for a native socket connection).
    private var escapeExplanation: String {
        if isExpanded {
            return "Escape closes this panel without ending your session."
        } else if media.captured {
            return "Escape goes to the running app, not to Photon. Press \u{2303}\u{2325}\u{21E7}Z to release input capture."
        } else {
            return "Escape has no effect right now — it's sent to the running app."
        }
    }

    private var microphoneBinding: Binding<Bool> {
        Binding(
            get: { app.state.session?.microphone ?? false },
            set: { app.setMicrophone(enabled: $0, deviceId: nil) }
        )
    }

    /// NCR-14 mic removal: `true` at session start; the engine sets this `false` the moment it
    /// notices the selected capture device is gone, independently of `microphone` itself (which
    /// the engine also forces off in lockstep) -- this is what lets the toggle read as
    /// disabled-because-unavailable rather than disabled-because-muted. Re-arms on replug without
    /// resuming capture on its own, so the toggle stays off until the player re-enables it.
    private var microphoneAvailable: Bool {
        app.state.session?.microphoneAvailable ?? true
    }

    // MARK: - Performance tab (UI-parity item 5)

    /// On top/bottom docks the pane scrolls vertically, like the other tabs, so the taller
    /// Detailed view (or a small window) scrolls instead of being clipped by the fixed shelf depth.
    private var performanceTab: some View {
        Group {
            if dock.isHorizontalEdge {
                ScrollView(.vertical) { performancePaneBody }
            } else {
                performancePaneBody
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
        .sheet(isPresented: $showDiagnostics) {
            DiagnosticsView().environmentObject(app)
        }
    }

    private var performancePaneBody: some View {
        VStack(alignment: .leading, spacing: 8) {
            if let requested = app.requestedStreamSummary {
                Text("Requested: " + requested).font(.caption).foregroundStyle(.secondary)
            }
            if let stream = currentSession?.stream {
                Text("Negotiated: \(stream.width)×\(stream.height) · \(stream.fps) fps · \(codecChipText ?? "Unknown codec")")
                    .font(.caption).foregroundStyle(.secondary)
            }
            let headerLayout = dock.isHorizontalEdge
                ? AnyLayout(HStackLayout(spacing: 8))
                : AnyLayout(VStackLayout(alignment: .leading, spacing: 8))
            headerLayout {
                Picker("Performance view", selection: $performanceViewMode) {
                    ForEach(PerformanceViewMode.allCases) { mode in
                        Text(mode.title).tag(mode)
                    }
                }
                .pickerStyle(.segmented)
                .labelsHidden()
                .frame(width: 180, alignment: .leading)
                if dock.isHorizontalEdge { Spacer(minLength: 8) }
                Button("Diagnostics…") { showDiagnostics = true }
                    .buttonStyle(.bordered)
                    .tint(.primary)
                    .accessibilityLabel("Open Diagnostics")
                    .accessibilityHint("Builds an inspectable, redacted diagnostic bundle. Nothing is sent anywhere unless you choose to export it.")
            }
            ScrollView(dock.isHorizontalEdge ? .horizontal : .vertical) {
                switch performanceViewMode {
                case .simple:
                    PerformanceSparklineCards(
                        state: app.state,
                        horizontalCardWidth: dock.isHorizontalEdge ? max(160, (viewport.width - 44) / 4) : nil
                    )
                case .detailed:
                    LatencyHUD(state: app.state, horizontal: dock.isHorizontalEdge)
                }
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
        }
        .padding(10)
        .frame(maxWidth: .infinity, alignment: .topLeading)
    }

    // MARK: - Auto-hide

    private func noteActivity() {
        isRevealed = true
        didAnnounceHidden = false
        scheduleAutoHide()
    }

    private func scheduleAutoHide() {
        cancelIdleTimer()
        // A collapsed pill hides on idle; an expanded shelf stays open once the player opened it
        // deliberately (a click/tap, or the forced-open menu/keyboard path above) -- auto-hiding
        // the shelf they are actively reading its Performance tab from would be actively hostile.
        guard !isExpanded else { return }
        let work = DispatchWorkItem { [self] in
            guard !pillHasAccessibilityFocus else {
                // VoiceOver is reading the pill right now -- don't take it away from underneath
                // that focus (PR #124 review item 2); check again once the idle delay has passed
                // once more rather than giving up on hiding it at all.
                scheduleAutoHide()
                return
            }
            isRevealed = false
            announceHiddenOnce()
        }
        idleWorkItem = work
        DispatchQueue.main.asyncAfter(deadline: .now() + Self.idleDelay, execute: work)
    }

    private func cancelIdleTimer() {
        idleWorkItem?.cancel()
        idleWorkItem = nil
    }

    /// Tells VoiceOver the HUD just auto-hid and how to bring it back -- otherwise a keyboard/
    /// VoiceOver player who was not the one to hide it (idle timer, not an explicit collapse) has
    /// no signal it went away at all (PR #124 review item 2).
    private func announceHiddenOnce() {
        guard !didAnnounceHidden else { return }
        didAnnounceHidden = true
        // AppKit's NSAccessibility.post, not SwiftUI's AccessibilityNotification (macOS 14+ only
        // -- this project targets macOS 13).
        NSAccessibility.post(
            element: NSApp as Any,
            notification: .announcementRequested,
            userInfo: [
                .announcement: "Session HUD hidden. Press Shift Command H to show it.",
                .priority: NSAccessibilityPriorityLevel.medium.rawValue,
            ]
        )
    }
}
