import Foundation
import GameController
import QuasarCore

/// Exercises the installed adapter callback and real hold timer using Apple's writable
/// snapshot profile. Snapshot setValue does not simulate driver callback delivery, so
/// the test invokes the installed valueChangedHandler after changing the button.
@main
struct TVControllerRouterTests {
    @MainActor static func main() async {
        let controller = GCController.withExtendedGamepad()
        let pad = controller.extendedGamepad!
        var opened = 0
        var sent = 0
        let router = TVControllerRouter(send: { _ in sent += 1 }, onMenu: { opened += 1 }, controllers: { [controller] })
        router.start()
        router.setMenuAvailable(true)
        router.setGameplayActive(true)
        // Gameplay sends within the callback: no heartbeat, hold timer or run-loop wait.
        for value: Float in [1, 0] {
            let before = sent
            pad.buttonA.setValue(value)
            pad.valueChangedHandler?(pad, pad.buttonA)
            precondition(sent == before + 1, "A edge must send before its callback returns")
        }
        let beforeStick = sent
        pad.leftThumbstick.xAxis.setValue(0.7)
        pad.valueChangedHandler?(pad, pad.leftThumbstick.xAxis)
        precondition(sent == beforeStick + 1, "Stick change must send before its callback returns")
        pad.leftThumbstick.xAxis.setValue(0)
        pad.valueChangedHandler?(pad, pad.leftThumbstick.xAxis)
        pad.buttonMenu.setValue(1)
        pad.valueChangedHandler?(pad, pad.buttonMenu)
        for _ in 0..<8 {
            try? await Task.sleep(for: .milliseconds(100))
            router.setGameplayActive(true)
            router.setMenuAvailable(true)
        }
        precondition(opened == 1, "Actual Menu callback/timer must open HUD during gameplay")
        pad.buttonMenu.setValue(0)
        pad.valueChangedHandler?(pad, pad.buttonMenu)
        router.setMenuAvailable(false)
        router.setGameplayActive(false)
        router.setMenuAvailable(true)
        pad.buttonMenu.setValue(1)
        pad.valueChangedHandler?(pad, pad.buttonMenu)
        try? await Task.sleep(for: .milliseconds(700))
        precondition(opened == 2, "HUD must remain available during reconnect/failure")
        router.stop()
        var pulseOpened = 0
        let pulseRouter = TVControllerRouter(send: { _ in }, onMenu: { pulseOpened += 1 }, controllers: { [controller] }, menuPressOpensHUD: true)
        pulseRouter.start()
        pulseRouter.setMenuAvailable(true)
        pulseRouter.setGameplayActive(true)
        // Replay the observed Simulator event: a down/up pulse in one callback turn.
        pad.buttonMenu.setValue(0)
        // An event's pressed argument must survive a snapshot that already shows release.
        pad.buttonMenu.pressedChangedHandler?(pad.buttonMenu, 1, true)
        pad.buttonMenu.pressedChangedHandler?(pad.buttonMenu, 0, false)
        precondition(pulseOpened == 1, "Simulator Menu pulse must open the HUD without waiting for a hold")
        // Preserve the already-working snapshot path, and coalesce both callbacks.
        pad.buttonMenu.setValue(1)
        pad.valueChangedHandler?(pad, pad.buttonMenu)
        pad.buttonMenu.pressedChangedHandler?(pad.buttonMenu, 1, true)
        precondition(pulseOpened == 2, "Menu callbacks must open once per press")
        pad.buttonMenu.setValue(0)
        pad.valueChangedHandler?(pad, pad.buttonMenu)
        pulseRouter.stop()
        precondition(pad.buttonMenu.pressedChangedHandler == nil, "Stop must remove button callbacks")
        var optionsOpened = 0
        let libraryRouter = TVControllerRouter(send: { _ in }, onMenu: {}, onGameOptions: { optionsOpened += 1 }, controllers: { [controller] })
        libraryRouter.start()
        libraryRouter.setGameOptionsAvailable(true)
        pad.buttonX.pressedChangedHandler?(pad.buttonX, 1, true)
        pad.buttonX.pressedChangedHandler?(pad.buttonX, 0, false)
        precondition(optionsOpened == 1, "X must open options for the focused library game")
        libraryRouter.setGameOptionsAvailable(false)
        precondition(pad.buttonX.pressedChangedHandler == nil, "Library overlays must release the X callback")
        libraryRouter.stop()
        precondition(pad.buttonX.pressedChangedHandler == nil, "Stop must remove library callbacks")
        print("TVControllerRouter actual callback tests passed")
    }
}
