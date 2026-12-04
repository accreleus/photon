import GameController
import SwiftUI
import QuasarGamepadMapping
#if canImport(QuartzCore)
import QuartzCore
#endif

/// Routes `GCController` input to the **UI** (library focus, sheet/quick-launcher dismissal, ⌘K)
/// whenever no session is active (`AppState.route != .play`) — `plan-2026-07-14-client-next.md`
/// Track D step 3.
///
/// This is deliberately a *separate* observer from `GamepadCapture`, which owns the in-session
/// wire-forwarding path (`attach()`/`detach()` driven by `MediaSessionController.start()/stop()`).
/// The two never run at once in practice — `LibraryView` (this class's owner) is only in the view
/// tree while `route != .play`, and `GamepadCapture` only forwards while a session is active — but
/// keeping them as independent files with independent `GCController` wiring means a future bug in
/// one can't leak input into the other. Both share the W3C mapping semantics (deadzone, sign
/// convention) via `QuasarGamepadMapping`, though this navigator itself never touches the wire
/// protocol — it only calls the closures `LibraryView` wires up.
///
/// ## Why polling, not `valueChangedHandler`
/// `GamepadCapture` reacts to `valueChangedHandler`, which fires on *changes* — fine for forwarding
/// raw state, but wrong for repeat-while-held navigation (holding the stick past the deadzone
/// doesn't keep re-firing the handler once the value stops changing). This navigator instead polls
/// the first connected controller's `extendedGamepad` at a steady rate and drives one
/// `GamepadDirectionalRepeat` per direction (pure state machine, `QuasarGamepadMapping`) to decide
/// when a poll tick should fire a move.
///
/// Only the **first** connected controller drives UI navigation — there is one UI focus cursor, so
/// unlike `GamepadCapture` (which forwards every pad by wire index for in-game multiplayer), a
/// second pad's input while browsing the library is simply ignored.
/// Which way a shoulder-button press should shift the active UI region (NCR-13 story 50).
enum GamepadRegionShift {
    case previous
    case next
}

final class GamepadUINavigator: ObservableObject {
    /// True immediately after gamepad-driven navigation (move or button); drives the "tv-mode"
    /// stronger focus glow (Track D step 3 #2). Reverts to `false` on mouse activity — see
    /// `noteMouseActivity()`, called from `LibraryView`'s tile `onHover`.
    @Published private(set) var isGamepadActive = false

    /// Move the UI focus one step. Wired by `LibraryView` to its existing `moveFocus` machinery.
    var onMove: ((MoveCommandDirection) -> Void)?
    /// A (buttonA): activate the focused tile.
    var onActivate: (() -> Void)?
    /// B (buttonB): dismiss the topmost sheet/overlay, if any.
    var onBack: (() -> Void)?
    /// Menu/start: open the ⌘K quick launcher.
    var onMenu: (() -> Void)?
    /// Left/right shoulder: shift which UI region gamepad directional input targets (NCR-13 story
    /// 50) -- e.g. between the server sidebar and the active content pane, or into a modal
    /// Settings sheet. Deliberately shoulder buttons, not Left/Right on the stick/d-pad: a region
    /// that itself needs Left/Right for in-region navigation (a multi-column library grid) must
    /// keep those, so region-shifting cannot share the same input.
    var onShiftRegion: ((GamepadRegionShift) -> Void)?

    /// Stick deadzone past which a direction counts as "held" (Track D step 3 acceptance: 0.5).
    private static let deadzone = 0.5
    /// Poll rate for the repeat state machine — fast enough that the 120ms fast-repeat interval
    /// reads as smooth, cheap enough to leave running the whole time the library is on screen.
    private static let pollInterval: TimeInterval = 1.0 / 60.0

    private var pollTimer: Timer?
    private var connectObserver: NSObjectProtocol?
    private var disconnectObserver: NSObjectProtocol?
    /// True between `attach()` and `detach()` — gates timer (re)starts from connect events.
    private var attached = false

    private var repeatUp = GamepadDirectionalRepeat()
    private var repeatDown = GamepadDirectionalRepeat()
    private var repeatLeft = GamepadDirectionalRepeat()
    private var repeatRight = GamepadDirectionalRepeat()

    private var lastAPressed = false
    private var lastBPressed = false
    private var lastMenuPressed = false
    private var lastLeftShoulderPressed = false
    private var lastRightShoulderPressed = false

    /// Start observing. Called from `LibraryView.onAppear` (i.e. whenever `route != .play`).
    /// The 60Hz poll timer runs **only while at least one controller is connected** — with no
    /// pad present there is nothing to poll and the timer would just burn wakeups/battery.
    func attach() {
        attached = true
        connectObserver = NotificationCenter.default.addObserver(
            forName: .GCControllerDidConnect, object: nil, queue: .main
        ) { [weak self] _ in
            self?.startPollingIfNeeded()
        }
        disconnectObserver = NotificationCenter.default.addObserver(
            forName: .GCControllerDidDisconnect, object: nil, queue: .main
        ) { [weak self] _ in
            // A disconnect mid-hold must not leave a direction stuck "held" forever.
            self?.resetRepeaters()
            if GCController.controllers().isEmpty { self?.stopPolling() }
        }
        startPollingIfNeeded()
    }

    private func startPollingIfNeeded() {
        guard attached, pollTimer == nil, !GCController.controllers().isEmpty else { return }
        pollTimer = Timer.scheduledTimer(withTimeInterval: Self.pollInterval, repeats: true) { [weak self] _ in
            self?.tick()
        }
    }

    private func stopPolling() {
        pollTimer?.invalidate()
        pollTimer = nil
    }

    /// Stop polling and drop all pad edge/repeat state. Called from `LibraryView.onDisappear`.
    func detach() {
        attached = false
        stopPolling()
        if let o = connectObserver { NotificationCenter.default.removeObserver(o) }
        connectObserver = nil
        if let o = disconnectObserver { NotificationCenter.default.removeObserver(o) }
        disconnectObserver = nil
        resetRepeaters()
        lastAPressed = false
        lastBPressed = false
        lastMenuPressed = false
        lastLeftShoulderPressed = false
        lastRightShoulderPressed = false
        isGamepadActive = false
    }

    /// Reverts the "gamepad active" focus-glow boost on mouse movement (tv-mode grammar: subtle by
    /// default, prominent only while the controller is the active input device).
    func noteMouseActivity() {
        isGamepadActive = false
    }

    private func resetRepeaters() {
        repeatUp = GamepadDirectionalRepeat()
        repeatDown = GamepadDirectionalRepeat()
        repeatLeft = GamepadDirectionalRepeat()
        repeatRight = GamepadDirectionalRepeat()
    }

    private func tick() {
        guard let pad = GCController.controllers().first?.extendedGamepad else { return }
        let now = CACurrentMediaTime()

        // W3C convention: GameController's stick Y is up-is-positive; "up" on screen is the
        // negative-axis direction once negated the same way GamepadMapper does for the wire, so we
        // work directly in GameController's raw (unnegated) sign here instead.
        let vertical = GamepadDirectionalInput.held(
            axis: Double(pad.leftThumbstick.yAxis.value),
            deadzone: Self.deadzone,
            negativeButton: pad.dpad.down.isPressed,
            positiveButton: pad.dpad.up.isPressed
        )
        let horizontal = GamepadDirectionalInput.held(
            axis: Double(pad.leftThumbstick.xAxis.value),
            deadzone: Self.deadzone,
            negativeButton: pad.dpad.left.isPressed,
            positiveButton: pad.dpad.right.isPressed
        )

        if repeatDown.update(held: vertical.negative, now: now) { fireMove(.down) }
        if repeatUp.update(held: vertical.positive, now: now) { fireMove(.up) }
        if repeatLeft.update(held: horizontal.negative, now: now) { fireMove(.left) }
        if repeatRight.update(held: horizontal.positive, now: now) { fireMove(.right) }

        let aPressed = pad.buttonA.isPressed
        if aPressed, !lastAPressed {
            onActivate?()
            isGamepadActive = true
        }
        lastAPressed = aPressed

        let bPressed = pad.buttonB.isPressed
        if bPressed, !lastBPressed {
            onBack?()
            isGamepadActive = true
        }
        lastBPressed = bPressed

        let menuPressed = pad.buttonMenu.isPressed
        if menuPressed, !lastMenuPressed {
            onMenu?()
            isGamepadActive = true
        }
        lastMenuPressed = menuPressed

        let leftShoulderPressed = pad.leftShoulder.isPressed
        if leftShoulderPressed, !lastLeftShoulderPressed {
            onShiftRegion?(.previous)
            isGamepadActive = true
        }
        lastLeftShoulderPressed = leftShoulderPressed

        let rightShoulderPressed = pad.rightShoulder.isPressed
        if rightShoulderPressed, !lastRightShoulderPressed {
            onShiftRegion?(.next)
            isGamepadActive = true
        }
        lastRightShoulderPressed = rightShoulderPressed
    }

    private func fireMove(_ direction: MoveCommandDirection) {
        onMove?(direction)
        isGamepadActive = true
    }
}
