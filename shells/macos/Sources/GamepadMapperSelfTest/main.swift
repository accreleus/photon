import Foundation
import QuasarGamepadMapping

/// Self-test for `GamepadMapper` (Track D acceptance #4: "make mapping a pure function of plain
/// floats/bools and test that").
///
/// Not an `XCTest` target: this dev/CI environment only has the Command Line Tools installed
/// (no full `Xcode.app`), so the `XCTest` module is unavailable — the same reason the rest of
/// this shell verifies with `swiftc -typecheck` (`scripts/check/typecheck-macos-shell.sh`) rather than
/// `swift test`. This executable asserts the button/axis ordering + the W3C sign convention with
/// synthetic `GamepadMapper.State` values and exits non-zero on any failure, so it is still a
/// real, automatable check: `swift run GamepadMapperSelfTest`.
var failures = 0

func check(_ name: String, _ condition: @autoclosure () -> Bool) {
    if condition() {
        print("ok   - \(name)")
    } else {
        print("FAIL - \(name)")
        failures += 1
    }
}

func check<T: Equatable>(_ name: String, _ actual: T, equals expected: T) {
    check("\(name) (expected \(expected), got \(actual))", actual == expected)
}

// Neutral state -> all-zero buttons, centered axes.
do {
    let (buttons, axes) = GamepadMapper.map(.init())
    check("neutral buttons all zero", buttons, equals: [Double](repeating: 0, count: 17))
    check("neutral axes all zero", axes, equals: [0, 0, 0, 0])
}

// Face buttons -> indices 0-3.
do {
    let (buttons, _) = GamepadMapper.map(.init(a: true, b: true, x: true, y: true))
    check("face buttons at 0-3", Array(buttons[0...3]), equals: [1, 1, 1, 1])
    check("nothing else set", Array(buttons[4...16]), equals: [Double](repeating: 0, count: 13))
}

// Shoulders -> 4/5.
do {
    let (buttons, _) = GamepadMapper.map(.init(leftShoulder: true))
    check("leftShoulder -> index 4", buttons[4], equals: 1)
    check("rightShoulder untouched -> index 5", buttons[5], equals: 0)
}

// Triggers -> 6/7, and they are ANALOG: a half-pulled trigger must arrive as a half, not as a
// press. A racing game reading 0-or-1 has no throttle.
do {
    let (buttons, _) = GamepadMapper.map(.init(rightTrigger: 1))
    check("leftTrigger untouched -> index 6", buttons[6], equals: 0)
    check("rightTrigger -> index 7", buttons[7], equals: 1)
}
do {
    let (buttons, _) = GamepadMapper.map(.init(leftTrigger: 0.42, rightTrigger: 0.75))
    check("leftTrigger travel rides index 6", buttons[6], equals: 0.42)
    check("rightTrigger travel rides index 7", buttons[7], equals: 0.75)
}
do {
    // Out-of-range values from a misbehaving driver are clamped, never forwarded: the wire
    // contract is 0..1 and the host trusts it.
    let (buttons, _) = GamepadMapper.map(.init(leftTrigger: -0.5, rightTrigger: 3))
    check("negative trigger clamps to 0", buttons[6], equals: 0)
    check("over-range trigger clamps to 1", buttons[7], equals: 1)
}

// Select -> 8.
do {
    let (buttons, _) = GamepadMapper.map(.init(select: true))
    check("select -> index 8", buttons[8], equals: 1)
}

// Menu/start (index 9) forwards like any other button (games need Start; D4's long-press
// chord is a capture-level timer, not a mapping-level suppression).
do {
    let (buttons, _) = GamepadMapper.map(.init(menu: true))
    check("menu/start -> index 9", buttons[9], equals: 1)
}

// Stick clicks -> 10/11.
do {
    let (buttons, _) = GamepadMapper.map(.init(leftStickButton: true, rightStickButton: true))
    check("leftStickButton -> index 10", buttons[10], equals: 1)
    check("rightStickButton -> index 11", buttons[11], equals: 1)
}

// D-pad -> 12-15, up/down/left/right order.
do {
    let (buttons, _) = GamepadMapper.map(.init(dpadLeft: true))
    check("dpad up/down/left/right order", Array(buttons[12...15]), equals: [0, 0, 1, 0])
}

// Home -> 16.
do {
    let (buttons, _) = GamepadMapper.map(.init(home: true))
    check("home -> index 16", buttons[16], equals: 1)
}

// Axis order: left x/y, right x/y.
do {
    let (_, axes) = GamepadMapper.map(.init(leftStickX: 0.5, rightStickX: -0.75))
    check("axis 0 = leftStickX", axes[0], equals: 0.5)
    check("axis 2 = rightStickX", axes[2], equals: -0.75)
}

// Y axis sign: GameController up=+1 must serialize as W3C down-is-positive (-1).
do {
    let up = GamepadMapper.map(.init(leftStickY: 1.0))
    check("left stick physically up -> axis 1 == -1.0 (W3C down-positive)", up.axes[1], equals: -1.0)

    let down = GamepadMapper.map(.init(rightStickY: -1.0))
    check("right stick physically down -> axis 3 == 1.0 (W3C down-positive)", down.axes[3], equals: 1.0)
}

// X axis sign passes through unchanged.
do {
    let (_, axes) = GamepadMapper.map(.init(leftStickX: -1.0, rightStickX: 1.0))
    check("leftStickX sign unchanged", axes[0], equals: -1.0)
    check("rightStickX sign unchanged", axes[2], equals: 1.0)
}

// --- GamepadDirectionalRepeat / GamepadDirectionalInput (Track D step 3) -------------------
// Pure repeat/deadzone state machine backing GamepadUINavigator's out-of-session UI navigation:
// "initial 350ms then 120ms while held past deadzone 0.5".

// Deadzone: axis magnitude must exceed 0.5 to count as held; a d-pad button always counts.
do {
    let belowDeadzone = GamepadDirectionalInput.held(axis: 0.4, deadzone: 0.5, negativeButton: false, positiveButton: false)
    check("axis 0.4 (< 0.5 deadzone) not held", !belowDeadzone.positive && !belowDeadzone.negative)

    let aboveDeadzone = GamepadDirectionalInput.held(axis: 0.6, deadzone: 0.5, negativeButton: false, positiveButton: false)
    check("axis 0.6 (> 0.5 deadzone) held positive", aboveDeadzone.positive)
    check("axis 0.6 not held negative", !aboveDeadzone.negative)

    let dpadOverridesDeadzone = GamepadDirectionalInput.held(axis: 0.0, deadzone: 0.5, negativeButton: true, positiveButton: false)
    check("d-pad button held regardless of axis", dpadOverridesDeadzone.negative)
}

// Repeat cadence: fire immediately on press, then wait 350ms for the first repeat, then 120ms
// between subsequent repeats, and stop the instant `held` goes false.
do {
    var repeater = GamepadDirectionalRepeat(initialDelay: 0.35, repeatInterval: 0.12)
    check("initial press fires immediately", repeater.update(held: true, now: 0.0))
    check("no fire before the 350ms initial delay elapses", !repeater.update(held: true, now: 0.2))
    check("fires exactly at the 350ms initial delay", repeater.update(held: true, now: 0.35))
    check("no fire before the next 120ms repeat interval elapses", !repeater.update(held: true, now: 0.40))
    check("fires exactly at the 120ms repeat interval", repeater.update(held: true, now: 0.47))
    check("releasing stops repeats", !repeater.update(held: false, now: 0.50))
    check("re-pressing after release fires immediately again", repeater.update(held: true, now: 0.60))
}

if failures == 0 {
    print("\nGamepadMapperSelfTest: all checks passed")
} else {
    print("\nGamepadMapperSelfTest: \(failures) check(s) FAILED")
}
exit(failures == 0 ? 0 : 1)
