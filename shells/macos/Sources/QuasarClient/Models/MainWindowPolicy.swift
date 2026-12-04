import Foundation

/// One `NSApp.windows` entry, reduced to the fields `MainWindowPolicy` needs. Kept dependency-free
/// from AppKit (no `NSWindow`) so this can be `swiftc`-compiled standalone — same pattern
/// `SidebarVisibilityPolicy` and `DetailSpecFormatting` use.
struct MainWindowSnapshot: Equatable {
    /// `styleMask.contains(.titled)` — true for an ordinary document/app window, false for
    /// HUD-style overlays and other chrome AppKit itself creates.
    var isTitled: Bool
    /// `window is NSPanel` — panels (about boxes, save dialogs, popovers hosted as windows) are
    /// never a candidate main window even when `isTitled` happens to be true.
    var isPanel: Bool
    /// `window.canBecomeMain` — NOT the criterion for "does a main window already exist" (see the
    /// type doc below); recorded only for logging, so a log line can show why AppKit itself was
    /// still refusing a window at the moment it was inspected.
    var canBecomeMain: Bool
    /// `window.title` — for logging only.
    var title: String
}

/// What `PhotonWindowCoordinator.ensureMainWindow()` should do about the current `NSApp.windows`
/// list.
enum MainWindowDecision: Equatable {
    /// A titled, non-panel window already exists at this index of the snapshot list — use it (and,
    /// if a fallback window was created earlier, close that fallback: at most one `RootView` may
    /// ever be alive).
    case useExisting(index: Int)
    /// No titled, non-panel window exists yet, but the bounded retry window hasn't elapsed — check
    /// again shortly rather than assuming SwiftUI's `WindowGroup` window is never coming.
    case waitAndRecheck
    /// No titled, non-panel window exists and the retry window has elapsed — build the AppKit
    /// fallback window.
    case createFallback
}

/// Pure decision for the race between SwiftUI's `WindowGroup` window and the AppKit fallback
/// `PhotonWindowCoordinator` used to build unconditionally on a single 0.25s guess (bug: a
/// hand-assembled SwiftPM app does not reliably deliver `applicationDidFinishLaunching` before
/// `WindowGroup` finishes constructing its window, so the guess sometimes fired while the real
/// window existed but was not yet `canBecomeMain` — the observed log was `existing=1` followed
/// immediately by `restored missing main window through AppKit host`, producing two live
/// `RootView` copies sharing one `AppState`: the stream rendered in one, input capture and the HUD
/// in the other).
///
/// The fix: "a main window already exists" must be judged by *presence* of a titled, non-panel
/// window, never by `canBecomeMain` — a window mid-construction is still a window, just one AppKit
/// has not finished promoting yet. Absence is judged with a bounded retry (checked at 0.25s
/// intervals for up to ~2s) instead of a single guess, so a window that is merely slow to appear is
/// not mistaken for a window that is never coming.
///
/// Kept dependency-free from AppKit (see `MainWindowSnapshot`) so this can be `swiftc`-compiled
/// standalone — same pattern `SidebarVisibilityPolicy` uses.
enum MainWindowPolicy {
    /// How long `ensureMainWindow()` keeps rechecking before it gives up and builds the fallback.
    static let maxWait: TimeInterval = 2.0

    /// - Parameters:
    ///   - windows: `NSApp.windows`, reduced to `MainWindowSnapshot`s, in `NSApp.windows` order.
    ///   - elapsed: seconds since the first check for this launch/reopen (0 on the first check).
    static func decide(windows: [MainWindowSnapshot], elapsed: TimeInterval) -> MainWindowDecision {
        if let index = windows.firstIndex(where: { $0.isTitled && !$0.isPanel }) {
            return .useExisting(index: index)
        }
        return elapsed < maxWait ? .waitAndRecheck : .createFallback
    }
}
