import Foundation

/// What `HomeView`'s `NavigationSplitView` sidebar column should be doing right now.
enum SidebarVisibilityIntent: Equatable {
    /// Shown (`NavigationSplitViewVisibility.all`).
    case expanded
    /// Hidden (`NavigationSplitViewVisibility.detailOnly`).
    case collapsed
}

/// Pure decision for `HomeView`'s sidebar collapse/reveal (review finding on PR #230): an
/// unconditional `columnVisibility = .detailOnly` start left a fresh install or a signed-out
/// player on `LoginView` with no visible way to add or switch a server unless they already knew
/// about the system sidebar toggle. `RootView` (`QuasarClientApp.swift`) already routes an empty
/// server list to `AddServerView` before `HomeView` ever mounts, so `hasConfiguredServers` is
/// normally already `true` by the time this runs -- it stays an explicit parameter rather than an
/// assumption, since a decision type should not silently depend on a guard one layer up that it
/// cannot see.
///
/// The rule: collapse only once signed in (`route == .library`) *and* at least one server is
/// configured -- that is the one state that reads as a single, web-like column by design. Every
/// other state (login screen, no servers) shows the sidebar, because that is the only way to add
/// or switch a server. Once the player has manually revealed the sidebar this session (the
/// user-menu "Show servers" item, or the system sidebar toggle -- both land in the same
/// `columnVisibility` binding `HomeView` observes), it stays expanded on `.library` too, until the
/// route leaves `.library` and comes back -- see `HomeView`'s doc comment on
/// `userRevealedSidebar` for why that flag is not reset on route change.
///
/// Kept dependency-free from SwiftUI (no `NavigationSplitViewVisibility`, no `AppState.Route`) so
/// this can be `swiftc`-compiled standalone -- same pattern `DetailSpecFormatting.swift` uses.
enum SidebarVisibilityPolicy {
    /// - Parameters:
    ///   - isLibraryRoute: `app.route == .library` -- true only once signed in.
    ///   - hasConfiguredServers: `!servers.servers.isEmpty`.
    ///   - userRevealedSidebar: true once the player has manually shown the sidebar this session.
    static func intent(
        isLibraryRoute: Bool,
        hasConfiguredServers: Bool,
        userRevealedSidebar: Bool
    ) -> SidebarVisibilityIntent {
        guard isLibraryRoute, hasConfiguredServers else { return .expanded }
        return userRevealedSidebar ? .expanded : .collapsed
    }
}
