/// Pure controller-slot assignment (NCR-13: multi-controller identity — the wire `i` field
/// `GamepadCapture` sends on every `gp` message, `protocol/input.md:27`,
/// `core/src/input.rs:137-145` `InputEvent::Gamepad::index`).
///
/// Deliberately **dependency-free** — no `GameController`, no `ObjectIdentifier` tied to a live
/// `GCController` — so slot assignment is a plain function of a connection list and is
/// unit-testable without hardware, the same reason `GamepadMapper` and
/// `GamepadDirectionalRepeat` in this module are pure. The only production caller is
/// `GamepadCapture` (in the `QuasarClient` app target), which builds one `ControllerIdentity` per
/// `GCController` it sees and keeps its own `[AnyHashable: Int]` slot table across calls.
public enum GamepadSlotAssigner {
    /// Slots are `0..<maxSlots`. Both `native-client-spec.md` §5.1's proposed rumble/haptic
    /// amendment and the capability report's `controllers[].player` field
    /// (`GamepadCapture.probeControllers()`, `FfiControllerInfo.player`) already assume a fixed,
    /// small player-slot count — `GCControllerPlayerIndex` itself only defines four
    /// (`.index1`...`.index4`), which is exactly the switch `probeControllers()` maps into that
    /// field today. A fifth simultaneous pad is physically real but has nowhere on the wire to be
    /// routed distinctly from the four that already have a home, so it is refused a slot
    /// (`slot(for:assigned:)` returns `nil`) rather than silently growing `i` past what the rest
    /// of the system already treats as the ceiling.
    public static let maxSlots = 4

    /// A minimal, `GameController`-framework-free description of one connected controller —
    /// exactly enough to assign it a stable wire slot.
    ///
    /// `token` is what actually decides identity: it must be unique for the lifetime of one
    /// physical connection and must never compare equal to any other connection's token, even a
    /// different physical pad of the identical make/model plugged in at the same time (two
    /// identical vendor/product ids are still two distinct connections). `GamepadCapture` builds
    /// this from `AnyHashable(ObjectIdentifier(controller))` — `GCController` already vends a
    /// distinct object per physical connection, so object identity alone is sufficient and
    /// requires no vendor/product/serial parsing.
    ///
    /// `vendorName` (`GCController.vendorName`) carries **no identity weight at all** — it is
    /// present only for the diagnostics line (`GamepadCapture`'s slot-map log), so a later
    /// hardware check reads which physical pad occupies which slot instead of just an opaque
    /// index. Two controllers reporting the identical `vendorName` must still land in two
    /// different slots, exactly as two controllers with different names would; see
    /// `GamepadSlotAssignerTests.testIdenticalVendorNamesStillGetDistinctSlots`.
    public struct ControllerIdentity {
        public let token: AnyHashable
        public let vendorName: String?

        public init(token: AnyHashable, vendorName: String?) {
            self.token = token
            self.vendorName = vendorName
        }
    }

    /// Assigns (or keeps) a stable slot for `connected`.
    ///
    /// - Parameters:
    ///   - connected: the controller being wired, in `GamepadCapture.wire(_:)`'s sense — called
    ///     once per controller, in connection order.
    ///   - assigned: the slot table for every controller still connected *before* this call,
    ///     keyed by `ControllerIdentity.token`. May or may not already contain `connected.token`
    ///     — both are handled the same way, which is what makes this safe to call unconditionally
    ///     from `wire(_:)` on every connect notification, including one `GamepadCapture` has
    ///     already seen (a duplicate notification must be a no-op, not a slot reassignment).
    /// - Returns: `assigned[connected.token]` unchanged if already present — a controller's slot
    ///   never moves while it stays connected, regardless of what connects or disconnects around
    ///   it. Otherwise the lowest slot in `0..<maxSlots` not already taken by some *other*
    ///   connected controller's token — so a freed slot (its previous occupant disconnected) is
    ///   immediately available to the next new connection, and slots are always packed toward 0
    ///   rather than growing unbounded. `nil` when all `maxSlots` are already taken by others —
    ///   the caller must not wire a pad that has nowhere to go.
    public static func slot(
        for connected: ControllerIdentity,
        assigned: [AnyHashable: Int]
    ) -> Int? {
        if let existing = assigned[connected.token] {
            return existing
        }
        let usedByOthers = Set(assigned.values)
        for candidate in 0..<maxSlots where !usedByOthers.contains(candidate) {
            return candidate
        }
        return nil
    }
}
