import QuasarGamepadMapping

@main
enum GamepadSlotAssignerTests {
    static func main() {
        testFirstControllerGetsSlotZero()
        testSecondControllerGetsTheNextFreeSlot()
        testConnectOrderAssignsSlotsInOrder()
        testAlreadyAssignedTokenKeepsItsSlot()
        testAnAlreadyConnectedPadsSlotIsUnaffectedByAnotherConnecting()
        testAnAlreadyConnectedPadsSlotIsUnaffectedByAnotherDisconnecting()
        testAFreedSlotIsReusedByTheNextNewConnection()
        testAFreedSlotIsTheLowestAvailableNotJustAnyAvailable()
        testIdenticalVendorNamesStillGetDistinctSlots()
        testASecondIdenticalControllerNeverReusesTheFirstsToken()
        testSlotCapRefusesAFifthSimultaneousController()
        testASlotFreedUnderTheCapIsAvailableAgainAfterBeingAtCap()
        print("==> GamepadSlotAssignerTests: all checks passed")
    }

    // MARK: - Basic connect-order assignment

    private static func testFirstControllerGetsSlotZero() {
        let a = identity("a")
        precondition(GamepadSlotAssigner.slot(for: a, assigned: [:]) == 0)
    }

    private static func testSecondControllerGetsTheNextFreeSlot() {
        let a = identity("a")
        let b = identity("b")
        let assigned: [AnyHashable: Int] = [a.token: 0]
        precondition(GamepadSlotAssigner.slot(for: b, assigned: assigned) == 1)
    }

    private static func testConnectOrderAssignsSlotsInOrder() {
        // Simulates GamepadCapture.wire(_:) calling this once per connect, folding each result
        // into the running table before the next call -- exactly production's call pattern.
        var assigned: [AnyHashable: Int] = [:]
        let tokens = ["a", "b", "c", "d"]
        var slots: [Int] = []
        for token in tokens {
            let id = identity(token)
            let slot = GamepadSlotAssigner.slot(for: id, assigned: assigned)!
            assigned[id.token] = slot
            slots.append(slot)
        }
        precondition(slots == [0, 1, 2, 3], "connect order 0,1,2,3, got \(slots)")
    }

    // MARK: - Stability: a connected pad's slot never moves

    private static func testAlreadyAssignedTokenKeepsItsSlot() {
        let a = identity("a")
        let assigned: [AnyHashable: Int] = [a.token: 2]
        precondition(GamepadSlotAssigner.slot(for: a, assigned: assigned) == 2)
    }

    private static func testAnAlreadyConnectedPadsSlotIsUnaffectedByAnotherConnecting() {
        let a = identity("a")
        let b = identity("b")
        var assigned: [AnyHashable: Int] = [a.token: 0]
        let bSlot = GamepadSlotAssigner.slot(for: b, assigned: assigned)!
        assigned[b.token] = bSlot
        // A re-query for `a` (e.g. a duplicate/no-op connect notification) must still answer 0,
        // not move because `b` took a slot after it.
        precondition(GamepadSlotAssigner.slot(for: a, assigned: assigned) == 0)
    }

    private static func testAnAlreadyConnectedPadsSlotIsUnaffectedByAnotherDisconnecting() {
        let a = identity("a")
        let b = identity("b")
        // `b` connected first and got slot 0; `a` connected second and got slot 1. `b` then
        // disconnects (removed from the table entirely, as GamepadCapture.unwire(_:) does) --
        // `a` must keep slot 1, not renumber down to fill the gap.
        let assignedBeforeDisconnect: [AnyHashable: Int] = [b.token: 0, a.token: 1]
        let assignedAfterDisconnect = assignedBeforeDisconnect.filter { $0.key != b.token }
        precondition(GamepadSlotAssigner.slot(for: a, assigned: assignedAfterDisconnect) == 1)
    }

    // MARK: - Disconnect/reconnect: a freed slot is reused, lowest first

    private static func testAFreedSlotIsReusedByTheNextNewConnection() {
        let a = identity("a")
        let b = identity("b")
        var assigned: [AnyHashable: Int] = [a.token: 0]
        let bSlot = GamepadSlotAssigner.slot(for: b, assigned: assigned)!
        assigned[b.token] = bSlot
        precondition(bSlot == 1)
        // `a` disconnects; a *different* new controller `c` connects next and should take the
        // slot `a` vacated (0), the lowest free slot -- not append at 2.
        assigned.removeValue(forKey: a.token)
        let c = identity("c")
        precondition(GamepadSlotAssigner.slot(for: c, assigned: assigned) == 0)
    }

    private static func testAFreedSlotIsTheLowestAvailableNotJustAnyAvailable() {
        // Slots 0 and 2 occupied, 1 and 3 free -- the next new connection must take 1, not 3.
        let a = identity("a")
        let c = identity("c")
        let assigned: [AnyHashable: Int] = [a.token: 0, c.token: 2]
        let d = identity("d")
        precondition(GamepadSlotAssigner.slot(for: d, assigned: assigned) == 1)
    }

    // MARK: - Identity: instance, never vendor/product metadata

    private static func testIdenticalVendorNamesStillGetDistinctSlots() {
        // Two physically distinct DualSense controllers report the identical vendorName --
        // identity must come from the token (object identity in production), never from the
        // name, or a second identical pad would collapse onto the first's slot.
        let first = GamepadSlotAssigner.ControllerIdentity(token: "instance-1", vendorName: "DualSense Wireless Controller")
        let second = GamepadSlotAssigner.ControllerIdentity(token: "instance-2", vendorName: "DualSense Wireless Controller")
        var assigned: [AnyHashable: Int] = [:]
        let firstSlot = GamepadSlotAssigner.slot(for: first, assigned: assigned)!
        assigned[first.token] = firstSlot
        let secondSlot = GamepadSlotAssigner.slot(for: second, assigned: assigned)!
        precondition(firstSlot != secondSlot, "identical vendorName must not collapse two distinct instances onto one slot")
        precondition(firstSlot == 0 && secondSlot == 1)
    }

    private static func testASecondIdenticalControllerNeverReusesTheFirstsToken() {
        // Re-querying the *first* identical-named controller's own token must still answer its
        // own slot, unaffected by the second one sharing its vendorName.
        let first = GamepadSlotAssigner.ControllerIdentity(token: "instance-1", vendorName: "Xbox Wireless Controller")
        let second = GamepadSlotAssigner.ControllerIdentity(token: "instance-2", vendorName: "Xbox Wireless Controller")
        let assigned: [AnyHashable: Int] = [first.token: 0, second.token: 1]
        precondition(GamepadSlotAssigner.slot(for: first, assigned: assigned) == 0)
    }

    // MARK: - Slot cap

    private static func testSlotCapRefusesAFifthSimultaneousController() {
        var assigned: [AnyHashable: Int] = [:]
        for (index, token) in ["a", "b", "c", "d"].enumerated() {
            assigned[identity(token).token] = index
        }
        precondition(assigned.count == GamepadSlotAssigner.maxSlots)
        let fifth = identity("e")
        precondition(
            GamepadSlotAssigner.slot(for: fifth, assigned: assigned) == nil,
            "a 5th simultaneous controller must be refused a slot, not silently assigned one past the cap"
        )
    }

    private static func testASlotFreedUnderTheCapIsAvailableAgainAfterBeingAtCap() {
        var assigned: [AnyHashable: Int] = [:]
        for (index, token) in ["a", "b", "c", "d"].enumerated() {
            assigned[identity(token).token] = index
        }
        let fifth = identity("e")
        precondition(GamepadSlotAssigner.slot(for: fifth, assigned: assigned) == nil)
        // One of the four disconnects; the fifth (still "new", never having held a slot) can now
        // take the freed one.
        assigned.removeValue(forKey: identity("b").token)
        precondition(GamepadSlotAssigner.slot(for: fifth, assigned: assigned) == 1)
    }

    // MARK: - Helpers

    private static func identity(_ token: String) -> GamepadSlotAssigner.ControllerIdentity {
        GamepadSlotAssigner.ControllerIdentity(token: token, vendorName: "Test Controller")
    }
}
