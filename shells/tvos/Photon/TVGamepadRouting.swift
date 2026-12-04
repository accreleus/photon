/// Local input ownership at the game/UI seam. The existing mapper owns wire meaning.
/// Resuming waits for neutral so the button that selected Resume never reaches the game.
///
/// State is sent on change, and `refresh(now:)` resends the last state while the pad is off
/// neutral and for `refreshTail` after its last change. The input channel is reliable and
/// ordered SCTP, and GStreamer leaves usrsctp's retransmission timeout at its 1 s minimum,
/// doubling on each expiry. When the last packet of a movement (say, the stick returning to
/// centre) is lost and nothing follows it, only that timer recovers it, so the game sees the
/// stick 1-4 s late. Anything sent after the loss lets SCTP fast-retransmit within a round trip
/// instead. Each message is the pad's whole state, so a resend changes nothing on the host.
struct TVGamepadRouting {
    enum Action {
        case send(GamepadMapper.State)
        case openMenu
    }
    private(set) var gameplayActive = false
    private var waitingForRelease = true
    private var menuDownAt: Double?
    private var lastSent: GamepadMapper.State?
    private var lastSentAt: Double?
    private var lastChangeAt: Double?

    static let refreshInterval = 1.0 / 60.0
    static let refreshTail = 0.25

    mutating func setGameplayActive(_ active: Bool) -> [Action] {
        guard gameplayActive != active else { return [] }
        gameplayActive = active
        waitingForRelease = true
        menuDownAt = nil
        lastSent = nil
        lastSentAt = nil
        lastChangeAt = nil
        return active ? [] : [.send(.init())]
    }

    mutating func update(_ state: GamepadMapper.State, now: Double) -> [Action] {
        guard gameplayActive else { return [] }
        if waitingForRelease {
            if Self.isNeutral(state) { waitingForRelease = false }
            return []
        }
        if state.menu {
            if menuDownAt == nil { menuDownAt = now }
            if let began = menuDownAt, now - began >= 0.5 {
                _ = setGameplayActive(false)
                return [.send(.init()), .openMenu]
            }
        } else { menuDownAt = nil }
        guard lastSent != state else { return [] }
        lastSent = state
        lastSentAt = now
        lastChangeAt = now
        return [.send(state)]
    }

    /// Resend the last state if it is still live and nothing went out for `refreshInterval`.
    mutating func refresh(now: Double) -> [Action] {
        guard gameplayActive, !waitingForRelease, let state = lastSent,
              let sentAt = lastSentAt, let changedAt = lastChangeAt else { return [] }
        guard state != GamepadMapper.State() || now - changedAt < Self.refreshTail else { return [] }
        guard now - sentAt >= Self.refreshInterval else { return [] }
        lastSentAt = now
        return [.send(state)]
    }

    private static func isNeutral(_ state: GamepadMapper.State) -> Bool {
        let mapped = GamepadMapper.map(state)
        return mapped.buttons.allSatisfy { $0 <= 0.05 }
            && mapped.axes.allSatisfy { abs($0) < 0.15 }
    }
}
