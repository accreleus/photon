/// Pure W3C Standard Gamepad mapping (`plan-2026-07-14-client-next.md` Track D step 1).
///
/// Deliberately **dependency-free** — no `GameController`, no `QuasarCore` — so the mapping is a
/// plain function of primitives and is unit-testable without hardware (Track D acceptance #4:
/// "make mapping a pure function of plain floats/bools and test that"). The only production
/// caller is `GamepadCapture` (in the `QuasarClient` app target), which reads a `GCExtendedGamepad`
/// and builds a `State` from it before calling `map`.
///
/// Button/axis order and the `gp` wire shape are defined by `core/src/input.rs:137-145`
/// (`InputEvent::Gamepad`) and `protocol/input.md`:
/// `{ "t": "gp", "i": <index>, "buttons": [0|1, ...], "axes": [-1.0..1.0, ...] }`.
public enum GamepadMapper {
    /// A plain-value snapshot of one extended-gamepad's raw state, decoupled from
    /// `GameController` types (`GCControllerButtonInput`, `GCControllerDirectionPad`, …).
    ///
    /// Field names follow the physical control, not the wire index — `map(_:)` owns the W3C
    /// index assignment so the ordering lives in exactly one place.
    public struct State: Equatable {
        public var a = false
        public var b = false
        public var x = false
        public var y = false
        public var leftShoulder = false
        public var rightShoulder = false
        /// Left trigger travel, `0.0..1.0`. Analog, not a bool: a trigger is an axis on every
        /// modern pad, and a racing game that receives only 0 or 1 has no throttle.
        public var leftTrigger: Double = 0
        /// Right trigger travel, `0.0..1.0`.
        public var rightTrigger: Double = 0
        public var select = false
        /// The menu/start button (`GCExtendedGamepad.buttonMenu`). Forwarded like any other
        /// button — games need Start for pause menus. D4's session-shelf-summon chord (NCR-16
        /// part 2, `GamepadCapture`/`GamepadShelfChord`) is a capture-level concern layered on
        /// top of this, not a replacement for it: holding Menu ≥500ms *additionally* fires the
        /// chord without withholding the press/release edges the game sees here.
        public var menu = false
        public var leftStickButton = false
        public var rightStickButton = false
        public var dpadUp = false
        public var dpadDown = false
        public var dpadLeft = false
        public var dpadRight = false
        public var home = false
        /// Left stick horizontal, `-1.0..1.0` (GameController convention: right is positive —
        /// same sign as W3C, no conversion needed).
        public var leftStickX: Double = 0
        /// Left stick vertical, `-1.0..1.0`, in **GameController's up-is-positive convention**.
        /// `map(_:)` negates this to the W3C down-is-positive convention.
        public var leftStickY: Double = 0
        /// Right stick horizontal, `-1.0..1.0` (same sign convention as `leftStickX`).
        public var rightStickX: Double = 0
        /// Right stick vertical, `-1.0..1.0`, GameController's up-is-positive convention (negated
        /// by `map(_:)`, like `leftStickY`).
        public var rightStickY: Double = 0

        public init(
            a: Bool = false, b: Bool = false, x: Bool = false, y: Bool = false,
            leftShoulder: Bool = false, rightShoulder: Bool = false,
            leftTrigger: Double = 0, rightTrigger: Double = 0,
            select: Bool = false, menu: Bool = false,
            leftStickButton: Bool = false, rightStickButton: Bool = false,
            dpadUp: Bool = false, dpadDown: Bool = false, dpadLeft: Bool = false, dpadRight: Bool = false,
            home: Bool = false,
            leftStickX: Double = 0, leftStickY: Double = 0,
            rightStickX: Double = 0, rightStickY: Double = 0
        ) {
            self.a = a; self.b = b; self.x = x; self.y = y
            self.leftShoulder = leftShoulder; self.rightShoulder = rightShoulder
            self.leftTrigger = leftTrigger; self.rightTrigger = rightTrigger
            self.select = select; self.menu = menu
            self.leftStickButton = leftStickButton; self.rightStickButton = rightStickButton
            self.dpadUp = dpadUp; self.dpadDown = dpadDown; self.dpadLeft = dpadLeft; self.dpadRight = dpadRight
            self.home = home
            self.leftStickX = leftStickX; self.leftStickY = leftStickY
            self.rightStickX = rightStickX; self.rightStickY = rightStickY
        }
    }

    /// Map one `State` snapshot to the W3C Standard Gamepad `buttons`/`axes` arrays that ride the
    /// `gp` wire message (`core/src/input.rs:137-145`).
    ///
    /// **Buttons** (17 entries, index 0-16, `input.md`/W3C order), each `0.0..1.0`. Every entry
    /// is analog because the wire shape is: `6`/`7` carry real trigger travel, and the rest are
    /// the digital `0`/`1` ends of the same range.
    /// `0` A, `1` B, `2` X, `3` Y, `4` left shoulder, `5` right shoulder, `6` left trigger,
    /// `7` right trigger, `8` select/back, `9` start/menu (forwarded — games need Start for
    /// pause menus; a **hold ≥500ms** *additionally* summons the session shelf, layered on top
    /// at capture level via `GamepadShelfChord`, not decided here), `10` left stick click,
    /// `11` right stick click, `12`-`15` d-pad up/down/left/right, `16` home/guide.
    ///
    /// **Axes** (4 entries): `0`/`1` left stick x/y, `2`/`3` right stick x/y. Y is **down is
    /// positive** per the W3C Standard Gamepad convention — the opposite of GameController's
    /// up-is-positive stick convention, so `State.leftStickY`/`rightStickY` are negated here.
    public static func map(_ s: State) -> (buttons: [Double], axes: [Double]) {
        let buttons: [Double] = [
            s.a ? 1 : 0,
            s.b ? 1 : 0,
            s.x ? 1 : 0,
            s.y ? 1 : 0,
            s.leftShoulder ? 1 : 0,
            s.rightShoulder ? 1 : 0,
            min(max(s.leftTrigger, 0), 1),
            min(max(s.rightTrigger, 0), 1),
            s.select ? 1 : 0,
            s.menu ? 1 : 0, // 9: start/menu. D4's long-press chord is a capture-level concern.
            s.leftStickButton ? 1 : 0,
            s.rightStickButton ? 1 : 0,
            s.dpadUp ? 1 : 0,
            s.dpadDown ? 1 : 0,
            s.dpadLeft ? 1 : 0,
            s.dpadRight ? 1 : 0,
            s.home ? 1 : 0,
        ]
        let axes: [Double] = [
            s.leftStickX,
            -s.leftStickY,
            s.rightStickX,
            -s.rightStickY,
        ]
        return (buttons, axes)
    }
}
