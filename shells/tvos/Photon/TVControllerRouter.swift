import Foundation
import GameController
import QuartzCore
import QuasarCore

/// One controller for the initial tvOS client. UIKit owns UI navigation; this adapter
/// reads a controller only while the stream owns it. Raw samples never wait on HTTP.
@MainActor
final class TVControllerRouter {
    private let send: (FfiInputEvent) -> Void
    private let onMenu: () -> Void
    private let onGameOptions: () -> Void
    private let menuPressOpensHUD: Bool
    private var menuPressHandled = false
    private var controller: GCController?
    private var remote: GCController?
    private var originalRemoteMenuGesture: GCControllerElement.SystemGestureState?
    private var routing = TVGamepadRouting()
    private var observations: [NSObjectProtocol] = []
    private var holdTimer: Timer?
    /// Drives `TVGamepadRouting.refresh(now:)` while gameplay owns the pad.
    private var refreshTimer: Timer?
    private var desiredGameplay = false
    private var menuAvailable = false
    private var gameOptionsAvailable = false
    private var menuRouting = TVGamepadRouting()
    private let controllers: () -> [GCController]
    private var originalMenuGesture: GCControllerElement.SystemGestureState?

    init(send: @escaping (FfiInputEvent) -> Void, onMenu: @escaping () -> Void,
         onGameOptions: @escaping () -> Void = {},
         controllers: @escaping () -> [GCController] = { GCController.controllers() },
         menuPressOpensHUD: Bool? = nil) {
        #if targetEnvironment(simulator)
        self.menuPressOpensHUD = menuPressOpensHUD ?? true
        #else
        self.menuPressOpensHUD = menuPressOpensHUD ?? false
        #endif
        self.controllers = controllers
        self.send = send
        self.onMenu = onMenu
        self.onGameOptions = onGameOptions
    }

    var controllerInfo: [FfiControllerInfo] {
        guard let controller else { return [] }
        return [FfiControllerInfo(kind: controller.productCategory.lowercased().replacingOccurrences(of: " ", with: "_"), rumble: false, haptics: false, player: 0)]
    }

    func start() {
        guard observations.isEmpty else { return }
        #if DEBUG
        startHeartbeat()
        #endif
        for name in [Notification.Name.GCControllerDidConnect, .GCControllerDidDisconnect] {
            observations.append(NotificationCenter.default.addObserver(forName: name, object: nil, queue: .main) { [weak self] _ in
                Task { @MainActor in self?.selectController() }
            })
        }
        selectController()
    }

    func stop() {
        #if DEBUG
        stopHeartbeat()
        #endif
        observations.forEach(NotificationCenter.default.removeObserver)
        observations.removeAll()
        unbind()
        unbindRemote()
    }

    func setGameplayActive(_ active: Bool) {
        guard desiredGameplay != active else { return }
        desiredGameplay = active
        apply(routing.setGameplayActive(active))
        configureInputOwnership()
        if active { sample() }
    }

    func setMenuAvailable(_ available: Bool) {
        guard menuAvailable != available else { return }
        menuAvailable = available
        _ = menuRouting.setGameplayActive(available)
        configureInputOwnership()
        sample()
    }

    func setGameOptionsAvailable(_ available: Bool) {
        guard gameOptionsAvailable != available else { return }
        gameOptionsAvailable = available
        configureInputOwnership()
    }

    private func selectController() {
        selectRemote()
        let available = controllers().filter { $0.extendedGamepad != nil }
        if let controller, available.contains(where: { $0 === controller }) { return }
        unbind()
        guard let next = available.first, let pad = next.extendedGamepad else { return }
        controller = next
        #if DEBUG
        NSLog("photon-controller: selected category=%@ connected=%d", next.productCategory, available.count)
        #endif
        next.playerIndex = .index1
        next.handlerQueue = .main
        originalMenuGesture = pad.buttonMenu.preferredSystemGestureState
        apply(routing.setGameplayActive(desiredGameplay))
        configureInputOwnership()
        sample()
    }

    private func unbind() {
        apply(routing.setGameplayActive(false))
        holdTimer?.invalidate()
        holdTimer = nil
        controller?.extendedGamepad?.valueChangedHandler = nil
        controller?.extendedGamepad?.buttonMenu.pressedChangedHandler = nil
        controller?.extendedGamepad?.buttonX.pressedChangedHandler = nil
        menuPressHandled = false
        if let originalMenuGesture { controller?.extendedGamepad?.buttonMenu.preferredSystemGestureState = originalMenuGesture }
        controller = nil
        originalMenuGesture = nil
    }

    private func selectRemote() {
        let next = controllers().first { $0.extendedGamepad == nil && $0.microGamepad != nil }
        if remote === next { return }
        unbindRemote()
        remote = next
        remote?.handlerQueue = .main
        originalRemoteMenuGesture = remote?.microGamepad?.buttonMenu.preferredSystemGestureState
        configureRemote()
    }

    private func unbindRemote() {
        remote?.microGamepad?.buttonMenu.pressedChangedHandler = nil
        if let originalRemoteMenuGesture { remote?.microGamepad?.buttonMenu.preferredSystemGestureState = originalRemoteMenuGesture }
        remote = nil
        originalRemoteMenuGesture = nil
    }

    private func configureRemote() {
        guard let button = remote?.microGamepad?.buttonMenu else { return }
        if menuAvailable {
            button.preferredSystemGestureState = .disabled
            button.pressedChangedHandler = { [weak self] _, _, pressed in
                MainActor.assumeIsolated {
                    guard pressed, let self, self.menuAvailable else { return }
                    self.apply(self.routing.setGameplayActive(false))
                    self.configureInputOwnership()
                    self.onMenu()
                }
            }
        } else {
            button.pressedChangedHandler = nil
            if let originalRemoteMenuGesture { button.preferredSystemGestureState = originalRemoteMenuGesture }
        }
    }

    private func configureInputOwnership() {
        configureRemote()
        guard let pad = controller?.extendedGamepad else { return }
        pad.buttonX.pressedChangedHandler = gameOptionsAvailable && !menuAvailable ? { [weak self] _, _, pressed in
            guard pressed else { return }
            MainActor.assumeIsolated { self?.onGameOptions() }
        } : nil
        holdTimer?.invalidate()
        holdTimer = nil
        if menuAvailable {
            pad.buttonMenu.preferredSystemGestureState = .disabled
            if menuPressOpensHUD {
                pad.buttonMenu.pressedChangedHandler = { [weak self] button, _, pressed in
                    MainActor.assumeIsolated {
                        #if DEBUG
                        NSLog("photon-controller: menu edge=%d snapshot=%d", pressed ? 1 : 0, button.isPressed ? 1 : 0)
                        #endif
                        self?.handleMenuTransition(pressed)
                    }
                }
            }
            pad.valueChangedHandler = { [weak self] pad, element in
                #if DEBUG
                if let button = element as? GCControllerButtonInput {
                    let name = element === pad.buttonMenu ? "menu" : element === pad.buttonOptions ? "options" : element === pad.buttonHome ? "home" : "game-button"
                    NSLog("photon-controller: %@ pressed=%d", name, button.isPressed ? 1 : 0)
                }
                #endif
                // GameController delivers on the explicitly selected main queue.
                MainActor.assumeIsolated {
                    guard let self else { return }
                    #if DEBUG
                    self.recordCallbackCadence(pad)
                    #endif
                    // Simulator forwards Menu as a momentary press/release pulse even when
                    // hardware is held. Its press opens controls; devices retain hold-to-open.
                    if self.menuPressOpensHUD, element === pad.buttonMenu {
                        self.handleMenuTransition(pad.buttonMenu.isPressed)
                        return
                    }
                    self.sample()
                }
            }
        } else {
            pad.valueChangedHandler = nil
            pad.buttonMenu.pressedChangedHandler = nil
            menuPressHandled = false
            if let originalMenuGesture { pad.buttonMenu.preferredSystemGestureState = originalMenuGesture }
        }
    }

    private func handleMenuTransition(_ pressed: Bool) {
        if !pressed { menuPressHandled = false; return }
        guard menuAvailable, !menuPressHandled else { return }
        menuPressHandled = true
        apply(routing.setGameplayActive(false))
        onMenu()
    }

    private func sample() {
        guard let pad = controller?.extendedGamepad, menuAvailable else { return }
        let state = Self.snapshot(pad)
        if routing.gameplayActive {
            apply(routing.update(state, now: CACurrentMediaTime()))
        } else {
            for action in menuRouting.update(state, now: CACurrentMediaTime()) {
                if case .openMenu = action { onMenu() }
            }
        }
        // valueChangedHandler has no callbacks while a button stays held.
        if state.menu && menuAvailable && holdTimer == nil {
            holdTimer = Timer.scheduledTimer(withTimeInterval: 0.05, repeats: true) { [weak self] _ in
                MainActor.assumeIsolated { self?.sample() }
            }
        } else if !state.menu || !menuAvailable {
            holdTimer?.invalidate()
            holdTimer = nil
        }
    }

    #if DEBUG
    // Input-path cadence diagnostics (tvOS input-lag investigation, 2026-09-15). One
    // `photon-controller: cadence` line per second while the pad is delivering: how many
    // `valueChangedHandler` callbacks arrived, how many mapped snapshots actually went to the
    // engine, the worst gap between consecutive callbacks, and the slowest `send` call. A
    // callback gap in the hundreds of milliseconds while the stick is moving points at
    // Bluetooth/GameController delivery or a blocked main queue; a slow `send` points at the
    // engine. Debug builds only; never account or server data.
    private var cadenceWindowStart: CFTimeInterval = 0
    private var cadenceLastCallback: CFTimeInterval = 0
    private var cadenceCallbacks = 0
    private var cadenceSends = 0
    private var cadenceMaxGapMs = 0.0
    private var cadenceMaxSendMs = 0.0
    /// Callbacks in the window with a stick past 0.2 deflection, so an idle window's long gap
    /// is not misread as a delivery stall.
    private var cadenceStickActive = 0
    /// `GCDevicePhysicalInputState.lastEventLatency` (tvOS 17): the framework's own measure of
    /// hardware event → delivery. Independent of the main queue.
    private var cadenceMaxHwLatencyMs = 0.0
    private var cadenceSumHwLatencyMs = 0.0
    /// `CACurrentMediaTime() - pad.lastEventTimestamp` at callback time: hardware event → this
    /// handler running on the main queue. The difference from the framework latency is main
    /// queue wait.
    private var cadenceMaxDeliveryMs = 0.0
    /// Main-queue heartbeat: a 120 Hz timer whose worst inter-fire gap says whether the main
    /// thread itself stalled during the window.
    private var heartbeatTimer: Timer?
    private var heartbeatLast: CFTimeInterval = 0
    private var heartbeatMaxGapMs = 0.0

    private func startHeartbeat() {
        guard heartbeatTimer == nil else { return }
        heartbeatLast = CACurrentMediaTime()
        heartbeatTimer = Timer.scheduledTimer(withTimeInterval: 1.0 / 120.0, repeats: true) { [weak self] _ in
            MainActor.assumeIsolated {
                guard let self else { return }
                let now = CACurrentMediaTime()
                self.heartbeatMaxGapMs = max(self.heartbeatMaxGapMs, (now - self.heartbeatLast) * 1000)
                self.heartbeatLast = now
            }
        }
        heartbeatTimer?.tolerance = 0
    }

    private func stopHeartbeat() {
        heartbeatTimer?.invalidate()
        heartbeatTimer = nil
    }

    private func recordCallbackCadence(_ pad: GCExtendedGamepad) {
        let now = CACurrentMediaTime()
        if cadenceWindowStart == 0 { cadenceWindowStart = now; cadenceLastCallback = now }
        cadenceCallbacks += 1
        cadenceMaxGapMs = max(cadenceMaxGapMs, (now - cadenceLastCallback) * 1000)
        cadenceLastCallback = now
        if abs(pad.leftThumbstick.xAxis.value) > 0.2 || abs(pad.leftThumbstick.yAxis.value) > 0.2
            || abs(pad.rightThumbstick.xAxis.value) > 0.2 || abs(pad.rightThumbstick.yAxis.value) > 0.2 {
            cadenceStickActive += 1
        }
        if let live = pad.controller?.input {
            let hw = live.lastEventLatency * 1000
            cadenceMaxHwLatencyMs = max(cadenceMaxHwLatencyMs, hw)
            cadenceSumHwLatencyMs += hw
        }
        cadenceMaxDeliveryMs = max(cadenceMaxDeliveryMs, (now - pad.lastEventTimestamp) * 1000)
        if now - cadenceWindowStart >= 1 {
            let meanHw = cadenceCallbacks > 0 ? cadenceSumHwLatencyMs / Double(cadenceCallbacks) : 0
            NSLog("photon-controller: cadence callbacks=%d stick_active=%d sends=%d max_gap_ms=%.1f hw_latency_ms[mean=%.1f max=%.1f] max_delivery_ms=%.1f main_max_gap_ms=%.1f max_send_ms=%.2f window_ms=%.0f",
                  cadenceCallbacks, cadenceStickActive, cadenceSends, cadenceMaxGapMs, meanHw, cadenceMaxHwLatencyMs,
                  cadenceMaxDeliveryMs, heartbeatMaxGapMs, cadenceMaxSendMs, (now - cadenceWindowStart) * 1000)
            cadenceWindowStart = now
            cadenceCallbacks = 0
            cadenceStickActive = 0
            cadenceSends = 0
            cadenceMaxGapMs = 0
            cadenceMaxHwLatencyMs = 0
            cadenceSumHwLatencyMs = 0
            cadenceMaxDeliveryMs = 0
            heartbeatMaxGapMs = 0
            cadenceMaxSendMs = 0
        }
    }
    #endif

    private func apply(_ actions: [TVGamepadRouting.Action]) {
        for action in actions {
            switch action {
            case let .send(state):
                let mapped = GamepadMapper.map(state)
                #if DEBUG
                let sendStarted = CACurrentMediaTime()
                #endif
                send(.gamepad(index: 0, buttons: mapped.buttons, axes: mapped.axes))
                #if DEBUG
                cadenceSends += 1
                cadenceMaxSendMs = max(cadenceMaxSendMs, (CACurrentMediaTime() - sendStarted) * 1000)
                #endif
            case .openMenu:
                configureInputOwnership()
                onMenu()
            }
        }
        syncRefreshTimer()
    }

    private func syncRefreshTimer() {
        if routing.gameplayActive, refreshTimer == nil {
            refreshTimer = Timer.scheduledTimer(withTimeInterval: TVGamepadRouting.refreshInterval, repeats: true) { [weak self] _ in
                MainActor.assumeIsolated {
                    guard let self else { return }
                    self.apply(self.routing.refresh(now: CACurrentMediaTime()))
                }
            }
            refreshTimer?.tolerance = TVGamepadRouting.refreshInterval / 4
        } else if !routing.gameplayActive {
            refreshTimer?.invalidate()
            refreshTimer = nil
        }
    }

    private static func snapshot(_ pad: GCExtendedGamepad) -> GamepadMapper.State {
        GamepadMapper.State(
            a: pad.buttonA.isPressed, b: pad.buttonB.isPressed,
            x: pad.buttonX.isPressed, y: pad.buttonY.isPressed,
            leftShoulder: pad.leftShoulder.isPressed, rightShoulder: pad.rightShoulder.isPressed,
            leftTrigger: Double(pad.leftTrigger.value), rightTrigger: Double(pad.rightTrigger.value),
            select: pad.buttonOptions?.isPressed ?? false, menu: pad.buttonMenu.isPressed,
            leftStickButton: pad.leftThumbstickButton?.isPressed ?? false,
            rightStickButton: pad.rightThumbstickButton?.isPressed ?? false,
            dpadUp: pad.dpad.up.isPressed, dpadDown: pad.dpad.down.isPressed,
            dpadLeft: pad.dpad.left.isPressed, dpadRight: pad.dpad.right.isPressed,
            home: pad.buttonHome?.isPressed ?? false,
            leftStickX: Double(pad.leftThumbstick.xAxis.value), leftStickY: Double(pad.leftThumbstick.yAxis.value),
            rightStickX: Double(pad.rightThumbstick.xAxis.value), rightStickY: Double(pad.rightThumbstick.yAxis.value)
        )
    }
}
