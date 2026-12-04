/// Self-test for `SidebarVisibilityPolicy.intent` (review finding on PR #230). No XCTest; same
/// swiftc-compiled-executable + `precondition` pattern as `DetailSpecFormattingTests.swift`.
@main
enum SidebarVisibilityPolicyTests {
    static func main() {
        testLoginRouteAlwaysExpands()
        testNoConfiguredServersAlwaysExpands()
        testLibraryWithServersCollapsesByDefault()
        testLibraryWithServersStaysExpandedOnceUserRevealed()
        print("==> SidebarVisibilityPolicyTests: all checks passed")
    }

    /// Not signed in yet (or signed out): the sidebar is the only way to switch servers, so it
    /// must be visible regardless of how many servers are configured or whether the player
    /// revealed it before.
    private static func testLoginRouteAlwaysExpands() {
        for hasServers in [true, false] {
            for revealed in [true, false] {
                precondition(
                    SidebarVisibilityPolicy.intent(
                        isLibraryRoute: false,
                        hasConfiguredServers: hasServers,
                        userRevealedSidebar: revealed
                    ) == .expanded,
                    "login route must always expand (hasServers=\(hasServers), revealed=\(revealed))"
                )
            }
        }
    }

    /// Zero configured servers: "Add Server" must be visible even if `route == .library` could
    /// somehow be reached in that state (defensive -- `RootView` normally never mounts `HomeView`
    /// with an empty server list at all).
    private static func testNoConfiguredServersAlwaysExpands() {
        for revealed in [true, false] {
            precondition(
                SidebarVisibilityPolicy.intent(
                    isLibraryRoute: true,
                    hasConfiguredServers: false,
                    userRevealedSidebar: revealed
                ) == .expanded,
                "no configured servers must always expand (revealed=\(revealed))"
            )
        }
    }

    /// The one state that collapses: signed in, at least one server configured, and the player
    /// has not manually revealed the sidebar yet.
    private static func testLibraryWithServersCollapsesByDefault() {
        precondition(
            SidebarVisibilityPolicy.intent(
                isLibraryRoute: true,
                hasConfiguredServers: true,
                userRevealedSidebar: false
            ) == .collapsed
        )
    }

    /// Once revealed (user-menu "Show servers", or the system sidebar toggle), it stays expanded
    /// on `.library` for the rest of the session.
    private static func testLibraryWithServersStaysExpandedOnceUserRevealed() {
        precondition(
            SidebarVisibilityPolicy.intent(
                isLibraryRoute: true,
                hasConfiguredServers: true,
                userRevealedSidebar: true
            ) == .expanded
        )
    }
}
