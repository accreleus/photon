import QuasarPlayerKit
import SwiftUI

/// The one place the app decides which surface is on screen, from `AppState.route` — which is
/// itself derived from the policy's snapshot. Nothing here assigns a screen; a screen is what the
/// current state *means*, so the UI cannot disagree with the state that produced it.
///
/// The library is where the two device idioms diverge, and they diverge because the hardware
/// does. An iPad has room to keep the server list permanently beside the library, the way the Mac
/// does, and switching servers is a thing people do on a tablet they use at a desk. An iPhone does
/// not have that room, so the same list is a sheet and the library owns the whole screen.
/// `horizontalSizeClass` rather than `UIDevice.current.userInterfaceIdiom`: an iPad in a narrow
/// Split View window is compact, and should get the phone's layout for exactly as long as it is.
struct RootView: View {
    @EnvironmentObject private var app: AppState
    @Environment(\.horizontalSizeClass) private var horizontalSizeClass

    var body: some View {
        ZStack {
            QuasarTheme.background.ignoresSafeArea()
            content
        }
        // `fullScreenCover`, not a pushed destination: a session takes the whole device, and a
        // navigation bar over a stream is a place to accidentally leave one running.
        .fullScreenCover(isPresented: .constant(app.route == .play)) {
            PlayView()
                .environmentObject(app)
        }
        .overlay(alignment: .top) {
            if app.protectedDataUnavailable {
                DeviceLockedBanner()
            }
        }
    }

    @ViewBuilder
    private var content: some View {
        switch app.route {
        case .onboarding:
            AddServerView(isOnboarding: true)
        case .login:
            LoginView()
        case .library, .play:
            if horizontalSizeClass == .regular {
                LibrarySplitView()
            } else {
                NavigationStack {
                    LibraryView()
                }
            }
        }
    }
}

/// The iPad layout: servers in a persistent sidebar, library in the detail column — the same
/// shape the macOS shell uses, for the same reason.
private struct LibrarySplitView: View {
    @EnvironmentObject private var app: AppState
    @EnvironmentObject private var servers: ServerStore

    @State private var columnVisibility: NavigationSplitViewVisibility = .automatic

    var body: some View {
        NavigationSplitView(columnVisibility: $columnVisibility) {
            ServerSidebar()
                .navigationSplitViewColumnWidth(min: 220, ideal: 260, max: 340)
        } detail: {
            NavigationStack {
                LibraryView()
            }
        }
    }
}

/// Says why the app cannot read its own stored sign-in right now.
///
/// Without this, a locked device looks exactly like a signed-out one: every Keychain item is
/// `WhenUnlockedThisDeviceOnly`, so the read simply returns nothing. Telling the player the
/// difference is the whole point — one of those states is their problem and the other is not.
private struct DeviceLockedBanner: View {
    var body: some View {
        AdvisoryBanner(
            systemImage: "lock.fill",
            message: "Device locked — stored sign-ins are unavailable until you unlock.",
            tone: .info
        )
        .transition(.move(edge: .top).combined(with: .opacity))
    }
}
