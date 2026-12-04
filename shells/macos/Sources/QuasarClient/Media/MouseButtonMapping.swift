import Foundation

/// Pure mapping from a native mouse-button event to the Linux `BTN_*` input code `input.md`
/// expects, kept as a standalone `Foundation`-only type (no `AppKit`, no `NSEvent`) so it is
/// testable with no view and no live mouse hardware — see `MouseButtonMappingTests.swift`
/// (`scripts/check/swift-tests.sh macos-mouse-button-mapping`), same pattern as `InputForwardingPolicy`.
///
/// `Kind` mirrors the three `NSEvent.EventType` families `InputCapture.handle` switches on for
/// mouse buttons (left has its own dedicated types, right has its own dedicated types, and every
/// other button — middle plus the extra side buttons on a 5-button mouse — shares
/// `.otherMouseDown`/`.otherMouseUp` distinguished only by `buttonNumber`); it exists purely so
/// this file never has to import `AppKit` to name the case it is mapping.
enum MouseButtonMapping {
    enum Kind {
        case left
        case right
        case other
    }

    /// `BTN_LEFT` (0x110 = 272).
    static let btnLeft: UInt32 = 0x110
    /// `BTN_RIGHT` (0x111 = 273).
    static let btnRight: UInt32 = 0x111
    /// `BTN_MIDDLE` (0x112 = 274).
    static let btnMiddle: UInt32 = 0x112
    /// `BTN_SIDE` (0x113 = 275) — the typical "back" side button on a 5-button mouse.
    static let btnSide: UInt32 = 0x113
    /// `BTN_EXTRA` (0x114 = 276) — the typical "forward" side button.
    static let btnExtra: UInt32 = 0x114
    /// `BTN_TASK` (0x117 = 279) — the last code in the contiguous `BTN_MIDDLE...BTN_TASK` extra-
    /// button range `buttonNumber` maps onto below. There is no further contiguous Linux code
    /// past this, so it is also the upper bound `code(for:buttonNumber:)` clamps `.other` to.
    static let btnTask: UInt32 = 0x117

    /// Map one mouse-button event to the Linux input code `input.md` expects, or `nil` when
    /// there is none (an `.other` button past the contiguous `BTN_MIDDLE...BTN_TASK` range).
    ///
    /// `buttonNumber` is `NSEvent.buttonNumber` (0 = left, 1 = right, 2 = middle, 3/4 = the extra
    /// side buttons); it is read only for `.other`, since `.left`/`.right` have their own
    /// dedicated `NSEvent` types and therefore a fixed answer regardless of the number AppKit
    /// happens to report for them.
    static func code(for kind: Kind, buttonNumber: Int) -> UInt32? {
        switch kind {
        case .left:
            return btnLeft
        case .right:
            return btnRight
        case .other:
            guard buttonNumber >= 2 else { return nil }
            let code = btnMiddle + UInt32(buttonNumber - 2)
            guard code <= btnTask else { return nil }
            return code
        }
    }
}
