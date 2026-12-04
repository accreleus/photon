import QuasarGamepadMapping

/// Pure decision logic for the session-shelf gamepad chord (NCR-16 part 2): hold Menu to summon
/// the shelf, then navigate/dismiss it without letting go of the pad. Factored out of
/// `GamepadCapture` so it's unit-testable the same way `GamepadRovingFocus` already is — a
/// standalone `swiftc` compile of just this file + `QuasarGamepadMapping` + a test file, no
/// `GameController`/AppKit/UniFFI dependency (see `scripts/check/swift-tests.sh macos-shelf-chord`).
///
/// `GamepadCapture` owns the actual hold-duration `Timer` (a pure function can't own one); this
/// only reports the down/up edges that arm/cancel it (`.chordArmed`/`.chordCancelled`) and the
/// navigation/dismiss edges that fire while the shelf is already capturing.
enum GamepadShelfChordEvent: Equatable {
    /// Menu went down. `GamepadCapture` starts (or restarts) the hold-duration timer on this.
    case chordArmed
    /// Menu came back up before the hold duration elapsed — an ordinary press, not the chord.
    /// `GamepadCapture` cancels its timer on this.
    case chordCancelled
    /// A d-pad/stick left-right edge while capturing — cycles the shelf's tabs.
    case move(ShelfDirection)
    /// B, or Menu again, while capturing — hands the pad back to gameplay.
    case dismiss
}

/// Deliberately its own type, not a reuse of `GamepadUINavigator`'s `GamepadRegionShift` — that
/// file imports `GameController`/`SwiftUI`, which would drag this one out of the
/// no-framework-dependency, `swiftc`-testable-standalone tier `GamepadRovingFocus` set the
/// precedent for. `GamepadCapture` maps this to whatever type its own `onShelfMove` callback
/// uses.
enum ShelfDirection: Equatable {
    case previous
    case next
}

enum GamepadShelfChord {
    /// Deadzone past which a stick axis counts as "pressed" for tab-cycling — the same threshold
    /// `GamepadUINavigator` uses for out-of-session UI navigation.
    static let moveDeadzone = 0.5

    /// Decide the event(s) for one state-change edge (`previous` is `nil` on a pad's first-ever
    /// snapshot). At most **one** event per call, ever — this is load-bearing, not just tidy: a
    /// dismiss edge must never also report a direction (e.g. B pressed while the stick is also
    /// deflected), and — the PR #131 review fix — Menu-down while already capturing must report
    /// *only* `.dismiss`, never `.chordArmed` alongside it. Emitting both let a held second Menu
    /// press both dismiss the shelf and re-arm the hold timer in the same edge, so
    /// `GamepadCapture` would reopen the shelf ~500ms after the player had just closed it with
    /// that exact press. While capturing, Menu means dismiss, full stop; the chord-arm/cancel
    /// pair only applies when the shelf is not already open.
    static func edges(previous: GamepadMapper.State?, new: GamepadMapper.State, isCapturing: Bool) -> [GamepadShelfChordEvent] {
        let menuWasDown = previous?.menu ?? false

        guard isCapturing else {
            if new.menu, !menuWasDown {
                return [.chordArmed]
            }
            if !new.menu, menuWasDown {
                return [.chordCancelled]
            }
            return []
        }

        let bWasDown = previous?.b ?? false
        if new.b, !bWasDown {
            return [.dismiss]
        }
        // Menu again while capturing is symmetric with the hold that opened it — the same
        // button always gets you back out, whether or not the player remembers B does too. It
        // does NOT also arm a fresh hold timer (see the doc comment above).
        if new.menu, !menuWasDown {
            return [.dismiss]
        }

        let wasLeft = (previous?.dpadLeft ?? false) || (previous?.leftStickX ?? 0) <= -moveDeadzone
        let wasRight = (previous?.dpadRight ?? false) || (previous?.leftStickX ?? 0) >= moveDeadzone
        let isLeft = new.dpadLeft || new.leftStickX <= -moveDeadzone
        let isRight = new.dpadRight || new.leftStickX >= moveDeadzone
        if isLeft, !wasLeft {
            return [.move(.previous)]
        }
        if isRight, !wasRight {
            return [.move(.next)]
        }
        return []
    }
}
