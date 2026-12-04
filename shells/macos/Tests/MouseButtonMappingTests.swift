import Foundation

/// Self-test for `MouseButtonMapping.code(for:buttonNumber:)` -- the pure mapping behind the
/// accreleus/photon right-click-not-captured fix. No XCTest, same swiftc-compiled-executable +
/// `precondition` pattern as `InputForwardingPolicyTests.swift`.
@main
enum MouseButtonMappingTests {
    static func main() {
        testLeftIsBtnLeftRegardlessOfButtonNumber()
        testRightIsBtnRightRegardlessOfButtonNumber()
        testOtherMapsTheContiguousMiddleThroughTaskRange()
        testOtherRejectsAButtonNumberBelowTwo()
        testOtherClampsPastBtnTaskToNil()
        print("==> MouseButtonMappingTests: all checks passed")
    }

    private static func testLeftIsBtnLeftRegardlessOfButtonNumber() {
        // `.left`/`.right` have their own dedicated `NSEvent` types, so the answer does not
        // depend on `buttonNumber` at all -- pin that with a couple of arbitrary values.
        precondition(MouseButtonMapping.code(for: .left, buttonNumber: 0) == MouseButtonMapping.btnLeft)
        precondition(MouseButtonMapping.code(for: .left, buttonNumber: 7) == MouseButtonMapping.btnLeft)
    }

    private static func testRightIsBtnRightRegardlessOfButtonNumber() {
        precondition(MouseButtonMapping.code(for: .right, buttonNumber: 1) == MouseButtonMapping.btnRight)
        precondition(MouseButtonMapping.code(for: .right, buttonNumber: 9) == MouseButtonMapping.btnRight)
    }

    private static func testOtherMapsTheContiguousMiddleThroughTaskRange() {
        // buttonNumber 2 = middle, 3 = the "back" side button, 4 = "forward" -- the typical
        // 5-button mouse layout `.otherMouseDown`/`.otherMouseUp` cover.
        precondition(MouseButtonMapping.code(for: .other, buttonNumber: 2) == MouseButtonMapping.btnMiddle)
        precondition(MouseButtonMapping.code(for: .other, buttonNumber: 3) == MouseButtonMapping.btnSide)
        precondition(MouseButtonMapping.code(for: .other, buttonNumber: 4) == MouseButtonMapping.btnExtra)
        // The top of the contiguous range (BTN_TASK, buttonNumber 7) still maps.
        precondition(MouseButtonMapping.code(for: .other, buttonNumber: 7) == MouseButtonMapping.btnTask)
    }

    private static func testOtherRejectsAButtonNumberBelowTwo() {
        // 0/1 are left/right, delivered as their own dedicated NSEvent types -- `.other` should
        // never see them, so treat them as unmapped rather than guessing.
        precondition(MouseButtonMapping.code(for: .other, buttonNumber: 0) == nil)
        precondition(MouseButtonMapping.code(for: .other, buttonNumber: 1) == nil)
    }

    private static func testOtherClampsPastBtnTaskToNil() {
        // A button number past the contiguous BTN_MIDDLE...BTN_TASK range is dropped, not
        // extrapolated into a made-up/likely-colliding Linux code.
        precondition(MouseButtonMapping.code(for: .other, buttonNumber: 8) == nil)
    }
}
