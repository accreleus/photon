/// Self-test for `MainWindowPolicy.decide` (fix for the duplicate-main-window bug: a
/// hand-assembled SwiftPM app's 0.25s AppKit-fallback guess fired while SwiftUI's `WindowGroup`
/// window existed but was not yet `canBecomeMain`, producing two live `RootView` copies sharing
/// one `AppState`). No XCTest; same swiftc-compiled-executable + `precondition` pattern as
/// `SidebarVisibilityPolicyTests.swift`.
@main
enum MainWindowPolicyTests {
    static func main() {
        testSwiftUIWindowNotYetMainCapableWaitsAt025s()
        testStillAbsentAt2sCreatesFallback()
        testTitledWindowPresentIsUsedRegardlessOfCanBecomeMain()
        testPanelOnlyIsNotTreatedAsMainWindow()
        testFallbackAndSwiftUIWindowBothPresentUsesTheFirstTitledWindow()
        testNoWindowsAtAllWaitsBeforeMaxWait()
        print("==> MainWindowPolicyTests: all checks passed")
    }

    /// The bug scenario at 0.25s: SwiftUI's window exists (`existing=1` in the field log) but
    /// AppKit has not yet marked it `canBecomeMain`. The old code used `canBecomeMain` as its
    /// existence check and built a duplicate; the fix must instead recognize the titled window is
    /// already there and wait for the *next* check.
    private static func testSwiftUIWindowNotYetMainCapableWaitsAt025s() {
        let windows = [
            MainWindowSnapshot(isTitled: true, isPanel: false, canBecomeMain: false, title: "Photon")
        ]
        precondition(
            MainWindowPolicy.decide(windows: windows, elapsed: 0.25) == .useExisting(index: 0),
            "a titled window must be used even before AppKit marks it canBecomeMain"
        )
    }

    /// No titled window at all, and the 2s retry budget has elapsed: only now build the fallback.
    private static func testStillAbsentAt2sCreatesFallback() {
        precondition(
            MainWindowPolicy.decide(windows: [], elapsed: 2.0) == .createFallback,
            "no window after the full retry window must create the fallback"
        )
    }

    /// A titled, non-panel window that AppKit already promoted to `canBecomeMain` is the ordinary
    /// steady-state case.
    private static func testTitledWindowPresentIsUsedRegardlessOfCanBecomeMain() {
        let windows = [
            MainWindowSnapshot(isTitled: true, isPanel: false, canBecomeMain: true, title: "Photon")
        ]
        precondition(MainWindowPolicy.decide(windows: windows, elapsed: 0.25) == .useExisting(index: 0))
    }

    /// A stray `NSPanel` (e.g. a save dialog left open) must never be mistaken for the main
    /// window, even if something marked it `isTitled`.
    private static func testPanelOnlyIsNotTreatedAsMainWindow() {
        let windows = [
            MainWindowSnapshot(isTitled: true, isPanel: true, canBecomeMain: true, title: "Save")
        ]
        precondition(
            MainWindowPolicy.decide(windows: windows, elapsed: 0.25) == .waitAndRecheck,
            "a panel must not satisfy the main-window check"
        )
    }

    /// Fallback already created, then SwiftUI's own window shows up too: both are titled,
    /// non-panel windows, so the policy picks the first one in `NSApp.windows` order. The
    /// coordinator (not this pure function) is responsible for recognizing that a *different*
    /// window than the fallback is now available and closing the fallback -- this test only
    /// documents that `decide` itself does not special-case which slot is the fallback.
    ///
    /// A second finding on the same coordinator (over-release crash: the fallback `NSWindow`
    /// defaulted `isReleasedWhenClosed == true` while `PhotonWindowCoordinator` also held a strong
    /// reference, so a close followed by a reopen over-released a freed object) is pure AppKit
    /// object-lifetime handling in `useExisting`/`createFallback`, not a change to this decision
    /// table -- `MainWindowPolicy.decide` never sees window identity or lifecycle, only the
    /// snapshot shape above, so there is no new case to add here. See
    /// `PhotonWindowCoordinator.clearFallbackWindow()` and the `isReleasedWhenClosed` comment in
    /// `createFallback()` in QuasarClientApp.swift.
    private static func testFallbackAndSwiftUIWindowBothPresentUsesTheFirstTitledWindow() {
        let windows = [
            MainWindowSnapshot(isTitled: true, isPanel: false, canBecomeMain: true, title: "Photon"),
            MainWindowSnapshot(isTitled: true, isPanel: false, canBecomeMain: true, title: "Photon")
        ]
        precondition(MainWindowPolicy.decide(windows: windows, elapsed: 2.25) == .useExisting(index: 0))
    }

    /// Zero windows at all, still inside the retry budget: keep waiting, don't give up early.
    private static func testNoWindowsAtAllWaitsBeforeMaxWait() {
        precondition(MainWindowPolicy.decide(windows: [], elapsed: 1.75) == .waitAndRecheck)
    }
}
