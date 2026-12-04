import Foundation

/// Pure directional-repeat state machine (`plan-2026-07-14-client-next.md` Track D step 3:
/// "Stick repeat: initial 350ms then 120ms while held past deadzone 0.5").
///
/// Dependency-free like `GamepadMapper` — a plain function of `(held, now)` pairs, decoupled from
/// `GameController`/`Timer` so the initial-delay → fast-repeat cadence is unit-testable without
/// hardware or a run loop. The only production caller is `GamepadUINavigator` (in the `QuasarClient`
/// app target), which polls a `GCExtendedGamepad`'s d-pad/stick state each tick, resolves it to a
/// `held` bool per direction (dpad button OR stick axis magnitude past the deadzone), and feeds
/// that + a monotonic clock into one `GamepadDirectionalRepeat` per direction.
///
/// Behavior: the first `update(held: true, ...)` after a release fires immediately (so a tap moves
/// focus with no perceived delay), then the next fire waits `initialDelay`, and every fire after
/// that waits `repeatInterval` — the standard press-and-hold repeat cadence.
public struct GamepadDirectionalRepeat: Equatable {
    public var initialDelay: TimeInterval
    public var repeatInterval: TimeInterval

    private var nextFireAt: TimeInterval?

    public init(initialDelay: TimeInterval = 0.35, repeatInterval: TimeInterval = 0.12) {
        self.initialDelay = initialDelay
        self.repeatInterval = repeatInterval
    }

    /// Advance the state machine by one tick. `now` is a monotonic clock reading (e.g.
    /// `CACurrentMediaTime()`); the caller is expected to call this at a steady poll rate.
    /// Returns `true` exactly on the ticks where a move should fire.
    @discardableResult
    public mutating func update(held: Bool, now: TimeInterval) -> Bool {
        guard held else {
            nextFireAt = nil
            return false
        }
        guard let next = nextFireAt else {
            // Rising edge: fire immediately, then arm the initial (slower) delay before repeats
            // start.
            nextFireAt = now + initialDelay
            return true
        }
        guard now >= next else { return false }
        nextFireAt = now + repeatInterval
        return true
    }
}

/// Resolve one axis (`-1.0...1.0`, W3C sign convention) + a d-pad bool pair to `held` booleans for
/// the negative/positive directions, applying `deadzone` to the axis. Shared by
/// `GamepadUINavigator` for both the left stick and the d-pad, so the deadzone constant and the
/// "d-pad OR stick" combination logic live in one tested place.
public enum GamepadDirectionalInput {
    /// `deadzone` is compared against the axis magnitude (`abs(axis) > deadzone`), matching Track
    /// D step 3's "deadzone 0.5" acceptance.
    public static func held(
        axis: Double,
        deadzone: Double,
        negativeButton: Bool,
        positiveButton: Bool
    ) -> (negative: Bool, positive: Bool) {
        let negative = negativeButton || axis < -deadzone
        let positive = positiveButton || axis > deadzone
        return (negative, positive)
    }
}
