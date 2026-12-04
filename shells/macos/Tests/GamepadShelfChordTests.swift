import QuasarGamepadMapping

@main
enum GamepadShelfChordTests {
    static func main() {
        testMenuDownArmsWhenNotCapturing()
        testMenuUpBeforeCapturingCancels()
        testNoEventsWhenNothingChangesAndNotCapturing()
        testDirectionalEdgesAreIgnoredWhenNotCapturing()
        testBDismissesWhileCapturing()
        testMenuAgainDismissesWhileCapturingWithoutArming()
        testDismissNeverAlsoReportsADirection()
        testDPadLeftRightEdgesMoveWhileCapturing()
        testStickPastDeadzoneMovesWhileCapturing()
        testStickWithinDeadzoneDoesNotMove()
        testHoldingADirectionOnlyFiresOnTheEdgeNotEveryTick()
        testHeldSecondMenuPressDoesNotReopenAfterDismissal()
        print("==> GamepadShelfChordTests: all checks passed")
    }

    // MARK: - Chord arm/cancel (mirrors GamepadCapture's Timer-driving edges)

    private static func testMenuDownArmsWhenNotCapturing() {
        let events = GamepadShelfChord.edges(previous: nil, new: state(menu: true), isCapturing: false)
        precondition(events == [.chordArmed])
    }

    private static func testMenuUpBeforeCapturingCancels() {
        let events = GamepadShelfChord.edges(previous: state(menu: true), new: state(menu: false), isCapturing: false)
        precondition(events == [.chordCancelled])
    }

    private static func testNoEventsWhenNothingChangesAndNotCapturing() {
        let s = state()
        precondition(GamepadShelfChord.edges(previous: s, new: s, isCapturing: false).isEmpty)
    }

    private static func testDirectionalEdgesAreIgnoredWhenNotCapturing() {
        // A d-pad press while the shelf hasn't been summoned must not itself move anything --
        // ordinary gameplay directional input is not shelf navigation.
        let events = GamepadShelfChord.edges(previous: state(), new: state(dpadRight: true), isCapturing: false)
        precondition(events.isEmpty)
    }

    // MARK: - While capturing

    private static func testBDismissesWhileCapturing() {
        let events = GamepadShelfChord.edges(previous: state(), new: state(b: true), isCapturing: true)
        precondition(events == [.dismiss])
    }

    private static func testMenuAgainDismissesWhileCapturingWithoutArming() {
        // PR #131 review fix: Menu-down while already capturing reports ONLY dismiss, never also
        // chordArmed. Emitting both let a held second Menu press dismiss the shelf and
        // immediately re-arm the hold timer in the same breath, reopening the shelf ~500ms after
        // the player had just closed it with that exact press.
        let events = GamepadShelfChord.edges(previous: state(), new: state(menu: true), isCapturing: true)
        precondition(events == [.dismiss])
    }

    private static func testDismissNeverAlsoReportsADirection() {
        // B pressed while the stick also happens to be deflected: dismiss only, no move.
        let events = GamepadShelfChord.edges(
            previous: state(), new: state(b: true, dpadRight: true), isCapturing: true
        )
        precondition(events == [.dismiss])
    }

    private static func testDPadLeftRightEdgesMoveWhileCapturing() {
        precondition(
            GamepadShelfChord.edges(previous: state(), new: state(dpadRight: true), isCapturing: true) == [.move(.next)]
        )
        precondition(
            GamepadShelfChord.edges(previous: state(), new: state(dpadLeft: true), isCapturing: true) == [.move(.previous)]
        )
    }

    private static func testStickPastDeadzoneMovesWhileCapturing() {
        let events = GamepadShelfChord.edges(
            previous: state(), new: state(leftStickX: 0.9), isCapturing: true
        )
        precondition(events == [.move(.next)])
    }

    private static func testStickWithinDeadzoneDoesNotMove() {
        let events = GamepadShelfChord.edges(
            previous: state(), new: state(leftStickX: 0.2), isCapturing: true
        )
        precondition(events.isEmpty)
    }

    private static func testHoldingADirectionOnlyFiresOnTheEdgeNotEveryTick() {
        // Two consecutive snapshots that are both "right held" report a move only on the first
        // transition -- GamepadCapture is expected to re-trigger tab cycling only via repeated
        // GameController state-change callbacks representing a fresh press, not a continuous hold
        // (there is no repeat-while-held behavior for shelf navigation, unlike library roving
        // focus).
        let held = state(dpadRight: true)
        precondition(GamepadShelfChord.edges(previous: state(), new: held, isCapturing: true) == [.move(.next)])
        precondition(GamepadShelfChord.edges(previous: held, new: held, isCapturing: true).isEmpty)
    }

    private static func testHeldSecondMenuPressDoesNotReopenAfterDismissal() {
        // The exact regression PR #131 review flagged: the shelf is open (isCapturing == true),
        // the player holds Menu a second time to dismiss it. GamepadCapture flips
        // isShelfCapturingInput to false the instant it sees .dismiss, so the *next* edge -- Menu
        // still physically held down, never released in between -- must not report a fresh
        // .chordArmed that would reopen the shelf out from under the player.
        let menuHeldDown = state(menu: true)
        let dismissEvents = GamepadShelfChord.edges(previous: state(), new: menuHeldDown, isCapturing: true)
        precondition(dismissEvents == [.dismiss])

        // Not a down-edge (previous.menu and new.menu are both true -- the pad never released
        // Menu in between), so nothing arms even though isCapturing has since gone false.
        let stillHeldEvents = GamepadShelfChord.edges(previous: menuHeldDown, new: menuHeldDown, isCapturing: false)
        precondition(stillHeldEvents.isEmpty)
    }

    // MARK: - Fixture

    private static func state(
        b: Bool = false, menu: Bool = false, dpadLeft: Bool = false, dpadRight: Bool = false, leftStickX: Double = 0
    ) -> GamepadMapper.State {
        GamepadMapper.State(b: b, menu: menu, dpadLeft: dpadLeft, dpadRight: dpadRight, leftStickX: leftStickX)
    }
}
