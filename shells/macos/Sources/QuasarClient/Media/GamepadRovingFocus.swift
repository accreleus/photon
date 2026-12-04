import SwiftUI

/// Pure roving-focus stepping (NCR-13 story 50): given an ordered list of focusable ids and the
/// currently focused one (`nil` = none yet), returns the id one directional gamepad move should
/// land on. `.up`/`.left` step backward, `.down`/`.right` step forward, wrapping at either end.
///
/// `LibraryView`'s grid needed a 2-D, column-aware version of this (`moveFocus`, unchanged by
/// NCR-13) because a grid's neighbors depend on layout. Everything NCR-13 adds — the server
/// sidebar's list, Settings' rows — is a plain 1-D list, so one small, independently-tested
/// function replaces N near-identical copies of "clamp an index" instead of teaching each new
/// screen its own off-by-one bugs.
enum GamepadRovingFocus {
    static func step<ID: Equatable>(
        in order: [ID], from current: ID?, direction: MoveCommandDirection
    ) -> ID? {
        guard !order.isEmpty else { return nil }
        guard let current, let index = order.firstIndex(of: current) else { return order.first }
        // `MoveCommandDirection` has exactly four cases (up/down/left/right, all of SwiftUI's
        // definition) -- every value is forward or backward, so there is no third outcome to
        // guard against here.
        let forward = direction == .down || direction == .right
        let delta = forward ? 1 : -1
        let next = (index + delta + order.count) % order.count
        return order[next]
    }
}
