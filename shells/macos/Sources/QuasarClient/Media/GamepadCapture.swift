import GameController
import QuasarCore
import QuasarGamepadMapping
import Foundation
import QuasarPlayerKit
#if canImport(QuartzCore)
import QuartzCore
#endif

/// Captures state from connected `GCController`s and forwards it to the Rust `MediaSession` as
/// `FfiInputEvent.gamepad` (`gp`) events (`input.md`; wire shape `core/src/input.rs:137-145`).
///
/// `GameController` is used rather than a macOS-only HID path because `GCController` works
/// identically on macOS/iOS/tvOS — this file is written to be portable to the future shared Apple
/// layer (`plan-2026-07-14-client-next.md` Track E) without a rewrite; only its call sites
/// (`attach()`/`detach()`, driven by `MediaSessionController`) are macOS-shell-specific today.
///
/// ## Mapping
/// `GamepadMapper` (a separate, dependency-free module) does the actual W3C Standard Gamepad
/// translation as a pure function of plain values, so it is unit-testable without hardware. This
/// class's job is purely `GameController`-framework plumbing: wiring `valueChangedHandler`,
/// coalescing to ≤250 Hz, and only sending when the *mapped* output actually differs from the
/// last send.
///
/// ## Routing (Track D refinement #2; CONNECT-SPEC step 9)
/// Gamepad events flow to the host whenever a session is active, **independent of the
/// keyboard/mouse capture toggle** (`InputCapture.isCaptured`) — a connected controller's input
/// is unambiguous, unlike the mouse/keyboard which share the desktop with the local UI.
/// `MediaSessionController` calls `attach()` from `bind()` and `detach()` from `release()`, so
/// forwarding is scoped to exactly "a session is active" (`PlayView` on-screen), regardless of
/// pointer capture. It is further gated on `isForwardingActive` (see that property's doc comment)
/// — "a session is active" is necessary but not sufficient: Photon must also be the frontmost app,
/// or a controller resting near a stick deadzone would keep driving the game after Cmd-Tab.
///
/// ## Reserved local chord (NCR-16 part 2)
/// The **menu button** (W3C index 9, `GCExtendedGamepad.buttonMenu`) still forwards to the host
/// on every press/release, exactly as before — most games bind pause to a press, not a hold, and
/// this keeps that working unmodified rather than withholding the edge until a hold/short
/// decision resolves. Holding it for `shelfChordHoldDuration` (500ms) *additionally* fires
/// `onShelfChordTriggered`, `SessionShelf`'s cue to summon itself and take pad input
/// (`isShelfCapturingInput = true`) — the same "send the press through, but also watch for a
/// hold" split real console guide buttons use for their own system overlays. While capturing,
/// gameplay forwarding pauses (`flush(index:)` below no-ops) and d-pad/stick edges instead reach
/// `onShelfMove`/`onShelfDismiss` so the shelf can be navigated without letting go of the pad.
final class GamepadCapture {
    /// Max send rate per pad (Track D refinement #1: "coalesce to ≤250Hz").
    private static let minSendInterval: CFTimeInterval = 1.0 / 250.0
    /// How long Menu must be held before it summons the session shelf instead of only forwarding
    /// (NCR-16 part 2).
    private static let shelfChordHoldDuration: TimeInterval = 0.5

    /// Forwards a mapped gamepad event toward the Rust session. Set by `MediaSessionController`.
    var send: ((FfiInputEvent) -> Void)?

    /// Notified whenever the connected-controller count changes (hot-plug), for future UI
    /// (Track D step 3: "expose connected-count to the shell").
    var onConnectedCountChange: ((Int) -> Void)?
    /// Notified whenever a mapped gamepad event is actually sent (NCR-11 HUD consolidation:
    /// "gamepad activity reveals" the auto-hidden session shelf). Fires on the same debounced,
    /// state-on-change cadence `flush(index:)` already sends on -- never per-poll-tick, so it
    /// can't itself spam an idle-timer reset.
    var onActivity: (() -> Void)?

    /// Fires once when Menu has been held continuously for `shelfChordHoldDuration` on the
    /// **first** wired pad (mirrors `GamepadUINavigator`'s "only pad 0 drives UI" rule — there is
    /// one shelf, so only one pad should be able to summon it). `SessionShelf` sets
    /// `isShelfCapturingInput = true` from this callback.
    var onShelfChordTriggered: (() -> Void)?
    /// Directional edges while `isShelfCapturingInput` is true, for cycling the shelf's tabs —
    /// left/right on either the d-pad or the left stick (past the same deadzone
    /// `GamepadUINavigator` uses), debounced to one edge per physical press/deflection rather than
    /// repeating every state-change tick.
    var onShelfMove: ((GamepadRegionShift) -> Void)?
    /// B (button B) while capturing dismisses the shelf and hands the pad back to gameplay.
    var onShelfDismiss: (() -> Void)?

    /// Set by `SessionShelf` once `onShelfChordTriggered` fires, and cleared when the shelf
    /// dismisses (either `onShelfDismiss` or the player collapsing it some other way). While
    /// `true`, `flush(index:)` withholds gameplay forwarding entirely — the pad belongs to the
    /// shelf, not the host, for exactly the shelf's duration. Clearing it forgets pending/last-
    /// sent state so the first post-resume snapshot always sends fresh, never suppressed as a
    /// duplicate of state the host was never told about.
    var isShelfCapturingInput = false {
        didSet {
            guard isShelfCapturingInput != oldValue, !isShelfCapturingInput else { return }
            forgetPendingState()
        }
    }

    /// Gamepad forwarding policy (CONNECT-SPEC step 9): `true` only while Photon is frontmost AND
    /// the session view is visible. Set by `MediaSessionController` -- frontmost from
    /// `NSApplication.didBecomeActive/didResignActiveNotification`, session-view-visible
    /// implicitly by never being read outside `attach()`...`detach()`'s lifetime. Unlike
    /// `InputCapture.isCaptured`, this does NOT gate on pointer-lock capture: a connected
    /// controller's input is unambiguous even with the mouse/keyboard released (see the type doc
    /// comment's "Routing" section) -- only losing the app or the session view should stop it.
    /// Defaults `true` so a pad connected before `MediaSessionController.bind()` calls
    /// `startObservingAppActivation()` is not silently dropped for the brief window before the
    /// real frontmost state is read.
    var isForwardingActive = true {
        didSet {
            // Same reasoning as `isShelfCapturingInput` above: clearing lets go of state without
            // sending anything (the policy's `FocusLost` release burst is the one release path,
            // POL-13), and the next resumed snapshot must not read as a suppressed duplicate of
            // state the host was never told about.
            guard isForwardingActive != oldValue, !isForwardingActive else { return }
            forgetPendingState()
        }
    }

    /// Currently connected controller count — a cheap, always-current snapshot (also used by
    /// `probeControllers()` for the capability report).
    static var connectedCount: Int { GCController.controllers().count }

    private var connectObserver: NSObjectProtocol?
    private var disconnectObserver: NSObjectProtocol?

    /// Last **mapped** (buttons, axes) sent per pad index. Comparison happens on the mapped
    /// output, not the raw `GamepadMapper.State` — so a change in a reserved-but-unmapped field
    /// (e.g. the menu button) never triggers a spurious send.
    private var lastSentMapped: [Int: (buttons: [Double], axes: [Double])] = [:]
    private var lastSentAt: [Int: CFTimeInterval] = [:]
    private var latestState: [Int: GamepadMapper.State] = [:]
    private var pendingTimers: [Int: Timer] = [:]
    /// Stable slot assignment for the lifetime of a connection. `GCController.controllers()` may
    /// already exclude a pad by the time its disconnect notification arrives, so looking up its
    /// array index during teardown cannot reliably neutralize the right slot.
    ///
    /// The assignment decision itself is `GamepadSlotAssigner.slot(for:assigned:)` (NCR-13: a
    /// pure, unit-tested function over a fake controller list — `GamepadSlotAssignerTests`,
    /// `scripts/check/swift-tests.sh macos-controller-identity`) — this dictionary is just the live table that
    /// function reads and this class writes back. Keyed by `AnyHashable(ObjectIdentifier(_:))`
    /// rather than `ObjectIdentifier` directly so it matches
    /// `GamepadSlotAssigner.ControllerIdentity.token`'s type without a second parallel table.
    private var controllerIndices: [AnyHashable: Int] = [:]
    /// Armed on pad 0's Menu-down edge, invalidated on its Menu-up edge before it fires — the
    /// shelf-summon chord timer (see the type doc comment).
    private var shelfChordTimer: Timer?
    /// Previous raw state per pad, so `handleChange` can edge-detect Menu/B/directional presses
    /// for the chord and the shelf-navigation callbacks above without a second poll loop the way
    /// `GamepadUINavigator` needs one (this class already gets called exactly on change). Decision
    /// logic itself lives in `GamepadShelfChord.edges` (pure, unit-tested); the deadzone constant
    /// lives there too.
    private var previousRawState: [Int: GamepadMapper.State] = [:]

    /// Start observing connect/disconnect and wire `valueChangedHandler`s on already-connected
    /// pads. Called by `MediaSessionController.start()`.
    func attach() {
        connectObserver = NotificationCenter.default.addObserver(
            forName: .GCControllerDidConnect, object: nil, queue: .main
        ) { [weak self] note in
            guard let controller = note.object as? GCController else { return }
            self?.wire(controller)
            self?.onConnectedCountChange?(Self.connectedCount)
        }
        disconnectObserver = NotificationCenter.default.addObserver(
            forName: .GCControllerDidDisconnect, object: nil, queue: .main
        ) { [weak self] note in
            guard let controller = note.object as? GCController else { return }
            self?.unwire(controller)
            self?.onConnectedCountChange?(Self.connectedCount)
        }
        GCController.controllers().forEach { wire($0) }
        onConnectedCountChange?(Self.connectedCount)
    }

    /// Stop observing and tear down all pad state. Called by `MediaSessionController.stop()`.
    func detach() {
        if let o = connectObserver { NotificationCenter.default.removeObserver(o) }
        if let o = disconnectObserver { NotificationCenter.default.removeObserver(o) }
        connectObserver = nil
        disconnectObserver = nil
        forgetPendingState()
        shelfChordTimer?.invalidate()
        shelfChordTimer = nil
        previousRawState.removeAll()
        // `unwire` still sends a neutral snapshot per slot: a pad that goes away is not a focus
        // loss, so the policy has no reason to release it and would keep it held forever.
        GCController.controllers().forEach { unwire($0) }
        controllerIndices.removeAll()
    }

    /// Forget the queued and last-sent state for every slot, keeping the connected controllers
    /// wired.
    ///
    /// It deliberately sends **nothing**. Releasing what the host still believes is held is the
    /// policy's `FocusLost` burst — it is the only side that knows what actually reached the wire,
    /// and it covers keys, mouse buttons and pads in one deterministic order (POL-13). Sending a
    /// neutral snapshot here as well would be a second, racing release path. Clearing
    /// `lastSentMapped` matters: the next real snapshot must not be suppressed as a duplicate of
    /// state the host no longer has.
    func forgetPendingState() {
        pendingTimers.values.forEach { $0.invalidate() }
        pendingTimers.removeAll()
        lastSentMapped.removeAll()
        lastSentAt.removeAll()
        latestState.removeAll()
    }

    /// Install the state-on-change handler for one controller's `extendedGamepad` profile.
    /// Controllers without an extended profile (e.g. a bare micro-gamepad) are not captured —
    /// there is no W3C-Standard-Gamepad-equivalent mapping for them.
    ///
    /// NCR-13: slot decision itself is `GamepadSlotAssigner.slot(for:assigned:)`, a pure function
    /// unit-tested against a fake controller list — this method's own job is purely
    /// `GameController` plumbing (building the `ControllerIdentity`, reading/writing the live
    /// `controllerIndices` table, wiring the handler) around that decision, the same split
    /// `GamepadMapper`/`handleChange(index:state:)` already establishes for the mapping itself.
    private func wire(_ controller: GCController) {
        guard let pad = controller.extendedGamepad else { return }
        let identity = GamepadSlotAssigner.ControllerIdentity(
            token: AnyHashable(ObjectIdentifier(controller)),
            vendorName: controller.vendorName
        )
        guard let index = GamepadSlotAssigner.slot(for: identity, assigned: controllerIndices) else {
            // maxSlots (4) already connected -- refuse this one rather than growing `i` past
            // what the capability report's `player` field and the proposed rumble/haptic
            // amendment both already treat as the ceiling (GamepadSlotAssigner's own doc
            // comment). No wire event was ever installed, so this controller's input is simply
            // never forwarded -- silent to the host, loud to whoever reads the diagnostics line.
            logSlotMap(event: "refused (at cap): \(controllerDiagnosticLabel(controller))")
            return
        }
        controllerIndices[identity.token] = index
        logSlotMap(event: "slot \(index) <- \(controllerDiagnosticLabel(controller))")
        pad.valueChangedHandler = { [weak self, weak controller] gamepad, _ in
            guard let self, let controller else { return }
            guard let index = self.controllerIndices[AnyHashable(ObjectIdentifier(controller))] else { return }
            self.handleChange(index: index, state: Self.snapshot(gamepad))
        }
    }

    private func unwire(_ controller: GCController) {
        let token = AnyHashable(ObjectIdentifier(controller))
        if let index = controllerIndices.removeValue(forKey: token) {
            if lastSentMapped[index] != nil || latestState[index] != nil {
                sendNeutral(index: index)
            }
            lastSentMapped.removeValue(forKey: index)
            lastSentAt.removeValue(forKey: index)
            latestState.removeValue(forKey: index)
            pendingTimers.removeValue(forKey: index)?.invalidate()
            logSlotMap(event: "slot \(index) -> freed (\(controllerDiagnosticLabel(controller)) disconnected)")
        }
        controller.extendedGamepad?.valueChangedHandler = nil
    }

    /// `GCController.vendorName` plus its product category, for the diagnostics line only —
    /// `GamepadSlotAssigner` never uses this for identity (see its own doc comment on
    /// `ControllerIdentity.vendorName`).
    private func controllerDiagnosticLabel(_ controller: GCController) -> String {
        let category = controller.productCategory
        let name = controller.vendorName ?? "unknown vendor"
        return category.isEmpty ? name : "\(name) (\(category))"
    }

    /// NCR-13: prints the current slot -> controller mapping on every assignment change, so a
    /// later hardware verification pass is a read of this log (Console.app, or a redirected
    /// `scripts/dev/dev-app.sh --run` session) rather than a live debugging session someone has to
    /// set up first. Mirrors the `"photon-shell: ..."` prefix convention the rest of this shell
    /// already uses for exactly this kind of "state a support session would otherwise need a
    /// debugger to see" line (e.g. `QuasarClientApp.swift`'s `photonShellLog`).
    private func logSlotMap(event: String) {
        let current = controllerIndices
            .sorted { $0.value < $1.value }
            .map { "\($0.value)" }
            .joined(separator: ",")
        FileHandle.standardError.write(
            Data("photon-shell: gamepad \(event); slots in use: [\(current)]\n".utf8)
        )
    }

    private func sendNeutral(index: Int) {
        let neutral = GamepadMapper.map(.init())
        send?(.gamepad(index: UInt32(index), buttons: neutral.buttons, axes: neutral.axes))
    }

    /// Read one `GCExtendedGamepad`'s current values into the pure `GamepadMapper.State`.
    private static func snapshot(_ pad: GCExtendedGamepad) -> GamepadMapper.State {
        GamepadMapper.State(
            a: pad.buttonA.isPressed,
            b: pad.buttonB.isPressed,
            x: pad.buttonX.isPressed,
            y: pad.buttonY.isPressed,
            leftShoulder: pad.leftShoulder.isPressed,
            rightShoulder: pad.rightShoulder.isPressed,
            leftTrigger: Double(pad.leftTrigger.value),
            rightTrigger: Double(pad.rightTrigger.value),
            select: pad.buttonOptions?.isPressed ?? false,
            menu: pad.buttonMenu.isPressed,
            leftStickButton: pad.leftThumbstickButton?.isPressed ?? false,
            rightStickButton: pad.rightThumbstickButton?.isPressed ?? false,
            dpadUp: pad.dpad.up.isPressed,
            dpadDown: pad.dpad.down.isPressed,
            dpadLeft: pad.dpad.left.isPressed,
            dpadRight: pad.dpad.right.isPressed,
            home: pad.buttonHome?.isPressed ?? false,
            leftStickX: Double(pad.leftThumbstick.xAxis.value),
            leftStickY: Double(pad.leftThumbstick.yAxis.value),
            rightStickX: Double(pad.rightThumbstick.xAxis.value),
            rightStickY: Double(pad.rightThumbstick.yAxis.value)
        )
    }

    /// Coalesce + rate-limit one raw state update for `index` (Track D refinement #1): send
    /// immediately if at least `minSendInterval` has passed since the last send for this pad,
    /// otherwise schedule exactly one coalesced send for when the window reopens — so a burst of
    /// analog-stick deltas collapses to ≤250 Hz without dropping the final state.
    private func handleChange(index: Int, state: GamepadMapper.State) {
        // Chord/shelf-navigation edge detection runs on pad 0 only (one shelf, same "only the
        // first pad drives UI" rule `GamepadUINavigator` uses) and independent of the send-rate
        // limiter below -- a held Menu button must not wait on the 250Hz coalescing window to be
        // noticed.
        if index == 0 {
            handleShelfChordAndNavigation(previous: previousRawState[index], new: state)
        }
        previousRawState[index] = state

        latestState[index] = state
        let now = CACurrentMediaTime()
        #if DEBUG || PHOTON_DEV_TOOLS
        recordCallbackCadence(index: index, state: state, now: now)
        #endif
        let elapsed = now - (lastSentAt[index] ?? -.greatestFiniteMagnitude)
        if elapsed >= Self.minSendInterval {
            pendingTimers[index]?.invalidate()
            pendingTimers[index] = nil
            flush(index: index)
        } else if pendingTimers[index] == nil {
            let delay = Self.minSendInterval - elapsed
            pendingTimers[index] = Timer.scheduledTimer(withTimeInterval: delay, repeats: false) { [weak self] _ in
                self?.pendingTimers[index] = nil
                self?.flush(index: index)
            }
        }
    }

    #if DEBUG || PHOTON_DEV_TOOLS
    // Control measurement for the tvOS input-lag investigation (2026-09-15): the same per-second
    // cadence line the tvOS router logs, so the Elite 2's Bluetooth report rate on a Mac can be
    // compared against the Apple TV's. Pad 0 only. Debug builds only.
    private var cadenceWindowStart: CFTimeInterval = 0
    private var cadenceLastCallback: CFTimeInterval = 0
    private var cadenceCallbacks = 0
    private var cadenceStickActive = 0
    private var cadenceMaxGapMs = 0.0

    private func recordCallbackCadence(index: Int, state: GamepadMapper.State, now: CFTimeInterval) {
        guard index == 0 else { return }
        if cadenceWindowStart == 0 { cadenceWindowStart = now; cadenceLastCallback = now }
        cadenceCallbacks += 1
        cadenceMaxGapMs = max(cadenceMaxGapMs, (now - cadenceLastCallback) * 1000)
        cadenceLastCallback = now
        if abs(state.leftStickX) > 0.2 || abs(state.leftStickY) > 0.2
            || abs(state.rightStickX) > 0.2 || abs(state.rightStickY) > 0.2 {
            cadenceStickActive += 1
        }
        if now - cadenceWindowStart >= 1 {
            FileHandle.standardError.write(Data(String(
                format: "photon-shell: gamepad cadence callbacks=%d stick_active=%d max_gap_ms=%.1f window_ms=%.0f\n",
                cadenceCallbacks, cadenceStickActive, cadenceMaxGapMs, (now - cadenceWindowStart) * 1000
            ).utf8))
            cadenceWindowStart = now
            cadenceCallbacks = 0
            cadenceStickActive = 0
            cadenceMaxGapMs = 0
        }
    }
    #endif

    /// Map the latest state for `index` and send it only if the mapped output differs from the
    /// last sent output (state-on-change, Track D refinement #1). No-ops entirely while the shelf
    /// owns pad input (NCR-16 part 2) -- gameplay forwarding pauses for exactly the shelf's
    /// duration, resuming automatically the moment `isShelfCapturingInput` clears -- or while
    /// `isForwardingActive` is false (Photon is not frontmost or the session view is not visible).
    private func flush(index: Int) {
        guard !isShelfCapturingInput, isForwardingActive else { return }
        guard let state = latestState[index] else { return }
        let mapped = GamepadMapper.map(state)
        if let last = lastSentMapped[index], last.buttons == mapped.buttons, last.axes == mapped.axes {
            return
        }
        lastSentMapped[index] = mapped
        lastSentAt[index] = CACurrentMediaTime()
        send?(.gamepad(index: UInt32(index), buttons: mapped.buttons, axes: mapped.axes))
        onActivity?()
    }

    // --- Shelf chord + navigation (NCR-16 part 2) -------------------------------------------

    /// Dispatches `GamepadShelfChord.edges` (the pure, unit-tested decision logic —
    /// `scripts/check/swift-tests.sh macos-shelf-chord`) to this instance's `Timer` and callbacks. All of this
    /// reads `previous`/`new` rather than a poll tick because `wire(_:)`'s `valueChangedHandler`
    /// only calls back on an actual change, which already gives clean press/release edges without
    /// a second timer loop.
    private func handleShelfChordAndNavigation(previous: GamepadMapper.State?, new: GamepadMapper.State) {
        for event in GamepadShelfChord.edges(previous: previous, new: new, isCapturing: isShelfCapturingInput) {
            switch event {
            case .chordArmed:
                // The press itself still forwards normally through the regular mapped-state path
                // in `flush(index:)` -- this timer only ever *adds* the shelf summon on top of
                // that, never replaces it.
                shelfChordTimer?.invalidate()
                shelfChordTimer = Timer.scheduledTimer(withTimeInterval: Self.shelfChordHoldDuration, repeats: false) { [weak self] _ in
                    self?.shelfChordTimer = nil
                    self?.onShelfChordTriggered?()
                }
            case .chordCancelled:
                shelfChordTimer?.invalidate()
                shelfChordTimer = nil
            case let .move(direction):
                onShelfMove?(direction == .previous ? .previous : .next)
            case .dismiss:
                // Belt-and-suspenders alongside GamepadShelfChord.edges no longer ever emitting
                // .chordArmed on the same edge as .dismiss (PR #131 review): a stale armed timer
                // from an earlier, still-in-flight hold must not fire and reopen the shelf right
                // after this dismiss.
                shelfChordTimer?.invalidate()
                shelfChordTimer = nil
                onShelfDismiss?()
            }
        }
    }

    // --- Capability-report probe (Track D step 3) -----------------------------------------

    /// Probe currently connected controllers for the `input.controllers[]` capability-report
    /// section (`native-client.md`). Point-in-time: reads `GCController.controllers()` directly
    /// with no prior observation needed — the report is posted once, at login.
    static func probeControllers() -> [FfiControllerInfo] {
        GCController.controllers().map { controller in
            let localities = controller.haptics?.supportedLocalities ?? []
            let player: Int32
            switch controller.playerIndex {
            case .index1: player = 0
            case .index2: player = 1
            case .index3: player = 2
            case .index4: player = 3
            default: player = -1
            }
            return FfiControllerInfo(
                kind: controllerTypeString(controller),
                // Any haptics locality implies at least basic dual-rumble-equivalent actuation;
                // the trigger localities specifically indicate DualSense-style adaptive-trigger
                // haptics. Best-effort — GameController exposes no finer "has rumble" flag. Both
                // are forward-data-only advertisements until the D5 force-feedback amendment
                // (`native-client-spec.md` §5.1) is signed off and actuation is implemented.
                rumble: !localities.isEmpty,
                haptics: localities.contains(.leftTrigger) || localities.contains(.rightTrigger),
                player: player
            )
        }
    }

    /// A short type string from `GCController.productCategory` (e.g. `"Xbox One"` →
    /// `"xbox_one"`), falling back to `"extended_gamepad"` when the category is empty.
    private static func controllerTypeString(_ controller: GCController) -> String {
        let category = controller.productCategory
        guard !category.isEmpty else { return "extended_gamepad" }
        return category.lowercased().replacingOccurrences(of: " ", with: "_")
    }
}
