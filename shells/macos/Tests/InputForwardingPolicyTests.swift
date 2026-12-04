import Foundation

/// Self-test for `InputForwardingPolicy.shouldForward` -- the pure "capture state -> forward or
/// drop" decision behind the capture-release input leak fix. No XCTest, same
/// swiftc-compiled-executable + `precondition` pattern as `GamepadRovingFocusTests.swift`.
@main
enum InputForwardingPolicyTests {
    static func main() {
        testCapturedForwards()
        testReleasedDrops()
        print("==> InputForwardingPolicyTests: all checks passed")
    }

    private static func testCapturedForwards() {
        precondition(InputForwardingPolicy.shouldForward(captured: true))
    }

    private static func testReleasedDrops() {
        // The bug this pins: Escape released capture (cursor freed, local UI interactive) but
        // `InputCapture.handle` kept calling `send` for every keyboard/mouse event regardless --
        // only `mouseMoved` even looked at `isCaptured`, and only to choose relative vs. absolute
        // motion, never to withhold the event outright. This decision is what `handle` now guards
        // on before it does anything else, so "released" must mean "never forward", not "forward
        // differently".
        precondition(!InputForwardingPolicy.shouldForward(captured: false))
    }
}
