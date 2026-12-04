@main
struct TVGamepadRoutingTests {
    static func states(_ actions: [TVGamepadRouting.Action]) -> [GamepadMapper.State] {
        actions.compactMap { if case let .send(state) = $0 { return state }; return nil }
    }
    static func opens(_ actions: [TVGamepadRouting.Action]) -> Bool {
        actions.contains { if case .openMenu = $0 { return true }; return false }
    }
    static func main() {
        var route = TVGamepadRouting()
        precondition(route.update(.init(a: true), now: 0).isEmpty, "UI presses cannot reach game")
        _ = route.setGameplayActive(true)
        precondition(route.update(.init(a: true), now: 0).isEmpty, "Launch button must be released")
        precondition(route.update(.init(), now: 0.1).isEmpty)
        let pressed = route.update(.init(a: true, leftTrigger: 0.4, leftStickY: 0.5), now: 0.2)
        let mapped = GamepadMapper.map(states(pressed)[0])
        precondition(mapped.buttons[0] == 1 && mapped.buttons[6] == 0.4 && mapped.axes[1] == -0.5)
        precondition(route.update(.init(a: true, leftTrigger: 0.4, leftStickY: 0.5), now: 0.21).isEmpty, "Duplicate state suppressed")
        precondition(states(route.setGameplayActive(false)) == [.init()], "HUD/focus loss releases held inputs")
        precondition(route.update(.init(b: true), now: 0.3).isEmpty, "HUD cancel doesn't leak")
        _ = route.setGameplayActive(true)
        precondition(route.update(.init(a: true), now: 0.4).isEmpty, "Resume selection doesn't leak")
        _ = route.update(.init(), now: 0.5)
        let shortDown = route.update(.init(menu: true), now: 1)
        precondition(states(shortDown)[0].menu && !opens(shortDown), "Short Start remains game input")
        let shortUp = route.update(.init(), now: 1.2)
        precondition(!states(shortUp)[0].menu && !opens(shortUp))
        _ = route.update(.init(menu: true), now: 2)
        precondition(!opens(route.update(.init(menu: true), now: 2.49)))
        let held = route.update(.init(menu: true), now: 2.5)
        precondition(opens(held) && states(held) == [.init()], "Hold releases inputs and opens HUD")
        precondition(!route.gameplayActive)
        precondition(route.update(.init(a: true, menu: true), now: 3).isEmpty, "Held chord cannot drive HUD selection into game")
        _ = route.setGameplayActive(true)
        precondition(route.update(.init(leftStickX: 0.9), now: 3.1).isEmpty, "Held stick waits for neutral")
        _ = route.update(.init(), now: 3.2)
        precondition(states(route.update(.init(select: true), now: 3.3))[0].select, "Options remains Select")
        precondition(states(route.setGameplayActive(false)) == [.init()], "Disconnect releases all")
        // Refresh: resend a live state so a lost packet is followed by another.
        var refresh = TVGamepadRouting()
        _ = refresh.setGameplayActive(true)
        _ = refresh.update(.init(), now: 10)
        precondition(refresh.refresh(now: 10.5).isEmpty, "Nothing sent yet, nothing to resend")
        let deflected = GamepadMapper.State(leftStickX: 0.8)
        precondition(states(refresh.update(deflected, now: 11)) == [deflected])
        precondition(refresh.refresh(now: 11.01).isEmpty, "No resend inside the interval")
        precondition(states(refresh.refresh(now: 11.02)) == [deflected], "Held stick is resent")
        precondition(refresh.refresh(now: 11.03).isEmpty, "Interval restarts after a resend")
        precondition(states(refresh.refresh(now: 15)) == [deflected], "Held stick keeps being resent")
        precondition(states(refresh.update(.init(), now: 16)) == [.init()])
        precondition(states(refresh.refresh(now: 16.1)) == [.init()], "Release is resent during the tail")
        precondition(refresh.refresh(now: 16.3).isEmpty, "Idle pad stops after the tail")
        _ = refresh.setGameplayActive(false)
        precondition(refresh.refresh(now: 20).isEmpty, "No resend outside gameplay")
        print("TVGamepadRoutingTests: all checks passed")
    }
}
