import SwiftUI

/// Self-test for `GamepadRovingFocus.step` (NCR-13 story 50) -- the pure "clamp an index" stepper
/// the server sidebar and Settings share. No XCTest, same swiftc-compiled-executable +
/// `precondition` pattern as `TransportSecurityTests.swift`.
@main
enum GamepadRovingFocusTests {
    static func main() {
        testEmptyOrderIsAlwaysNil()
        testNoCurrentFocusLandsOnFirst()
        testCurrentNotInOrderLandsOnFirst()
        testDownStepsForwardAndWraps()
        testUpStepsBackwardAndWraps()
        testRightBehavesLikeDownAndLeftBehavesLikeUp()
        print("==> GamepadRovingFocusTests: all checks passed")
    }

    private static func testEmptyOrderIsAlwaysNil() {
        precondition(GamepadRovingFocus.step(in: [Int](), from: nil, direction: .down) == nil)
        precondition(GamepadRovingFocus.step(in: [Int](), from: 3, direction: .up) == nil)
    }

    private static func testNoCurrentFocusLandsOnFirst() {
        precondition(GamepadRovingFocus.step(in: ["a", "b", "c"], from: nil, direction: .down) == "a")
        precondition(GamepadRovingFocus.step(in: ["a", "b", "c"], from: nil, direction: .up) == "a")
    }

    private static func testCurrentNotInOrderLandsOnFirst() {
        // A stale id (e.g. a server just removed) must not crash or return nil -- it should
        // recover onto the first item, the same "no current focus" behavior above.
        precondition(GamepadRovingFocus.step(in: ["a", "b", "c"], from: "z", direction: .down) == "a")
    }

    private static func testDownStepsForwardAndWraps() {
        precondition(GamepadRovingFocus.step(in: ["a", "b", "c"], from: "a", direction: .down) == "b")
        precondition(GamepadRovingFocus.step(in: ["a", "b", "c"], from: "b", direction: .down) == "c")
        precondition(GamepadRovingFocus.step(in: ["a", "b", "c"], from: "c", direction: .down) == "a")
    }

    private static func testUpStepsBackwardAndWraps() {
        precondition(GamepadRovingFocus.step(in: ["a", "b", "c"], from: "c", direction: .up) == "b")
        precondition(GamepadRovingFocus.step(in: ["a", "b", "c"], from: "a", direction: .up) == "c")
    }

    private static func testRightBehavesLikeDownAndLeftBehavesLikeUp() {
        precondition(GamepadRovingFocus.step(in: ["a", "b", "c"], from: "a", direction: .right) == "b")
        precondition(GamepadRovingFocus.step(in: ["a", "b", "c"], from: "a", direction: .left) == "c")
    }
}
