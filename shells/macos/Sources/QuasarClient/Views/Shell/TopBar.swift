import SwiftUI
import QuasarPlayerKit

/// The signed-in shell's topbar (web-parity gap #8): `AppLayout.tsx`/`home.css`'s `.topbar.home` —
/// brand mark + wordmark, Home/Library nav pills, a centered search pill that widens on focus, and
/// an avatar+name+chevron user menu. Composed into `LibraryView.header` in place of the previous
/// plain title-row header.
///
/// Two structural differences from the web shell, both deliberate (see the PR body's "what to
/// look at" checklist):
///  - **Home** routes to the same library destination as **Library** for now (`AppState.route` has
///    no hero/home page yet — gap #1, "no Home/hero/featured rail exists at all" is out of this
///    lane's scope). The pill still renders so the nav shape matches web's; wiring it to a real
///    Home page is the TODO a future lane picks up.
///  - Web has no server picker at all (one account, one control plane per web deployment); native
///    is multi-server. Rather than invent a web-side concept, the existing sidebar stays the
///    reachable affordance for it, just collapsed by default (`HomeView`'s `columnVisibility`) so
///    the signed-in shell reads as single-column like web's until a player asks for it — the
///    user-menu's "Show servers" item is the discoverable way back to it.
struct TopBar: View {
    enum NavDestination: Hashable { case home, library }

    @Binding var searchText: String
    var searchFocused: FocusState<Bool>.Binding
    let currentDestination: NavDestination
    let username: String?
    let serverName: String?
    let onSelectDestination: (NavDestination) -> Void
    let onShowServers: () -> Void
    let onRefresh: () -> Void
    let onSettings: () -> Void
    let onSignOut: () -> Void

    @ScaledMetric(relativeTo: .body) private var barMinHeight: CGFloat = 56

    var body: some View {
        HStack(spacing: QuasarSpacing.s6) {
            brand
            nav
            Spacer(minLength: QuasarSpacing.s4)
            SearchPillField(text: $searchText, placeholder: "Search apps…", focused: searchFocused)
            Spacer(minLength: QuasarSpacing.s4)
            userMenu
        }
        .padding(.horizontal, QuasarSpacing.s6)
        .frame(minHeight: barMinHeight)
        .background(.ultraThinMaterial)
        .background(QuasarTheme.Glass.panel)
        .overlay(alignment: .bottom) {
            Rectangle().fill(QuasarTheme.Line.hairline).frame(height: 1)
        }
    }

    // MARK: - Brand

    private var brand: some View {
        HStack(spacing: QuasarSpacing.s2) {
            QuasarMarkView(size: 24)
            QuasarWordmarkText(size: 12)
                .foregroundStyle(QuasarTheme.textPrimary)
        }
        .accessibilityElement(children: .combine)
        .accessibilityLabel("Quasar")
    }

    // MARK: - Nav pills (web-parity gap #8: `navItems.ts` `buildUserNav()` — exactly Home/Library)

    private var nav: some View {
        HStack(spacing: QuasarSpacing.s1) {
            navPill("Home", destination: .home)
            navPill("Library", destination: .library)
        }
    }

    private func navPill(_ title: String, destination: NavDestination) -> some View {
        let isActive = currentDestination == destination
        return Button {
            onSelectDestination(destination)
        } label: {
            Text(title)
                .font(.quasarUI(size: QuasarTypeScale.sm, weight: .semibold, relativeTo: .footnote))
                .foregroundStyle(isActive ? QuasarTheme.textPrimary : QuasarTheme.textSecondary)
                .padding(.horizontal, QuasarSpacing.s3)
                .padding(.vertical, QuasarSpacing.s2)
                .background(
                    RoundedRectangle(cornerRadius: QuasarRadius.control)
                        .fill(isActive ? QuasarTheme.Glass.control : Color.clear)
                )
        }
        .buttonStyle(.plain)
        .accessibilityLabel(title)
        .accessibilityAddTraits(isActive ? [.isButton, .isSelected] : .isButton)
    }

    // MARK: - User menu (web-parity gap #8: `.user-btn`/`.user-pop`)

    @State private var showMenu = false

    private var userMenu: some View {
        Button {
            showMenu = true
        } label: {
            HStack(spacing: QuasarSpacing.s2) {
                AvatarBadge(name: username ?? "?", diameter: 26)
                if let username {
                    Text(username)
                        .font(.quasarUI(size: QuasarTypeScale.sm, weight: .medium, relativeTo: .footnote))
                        .foregroundStyle(QuasarTheme.textPrimary)
                        .lineLimit(1)
                }
                Image(systemName: "chevron.down")
                    .font(.system(size: 9, weight: .semibold))
                    .foregroundStyle(QuasarTheme.textTertiary)
            }
        }
        .buttonStyle(.plain)
        .accessibilityLabel(username.map { "Account menu for \($0)" } ?? "Account menu")
        .popover(isPresented: $showMenu, arrowEdge: .top) {
            userPopover
        }
    }

    /// 248px wide, matching `.user-pop`'s web width — profile summary, then utility actions
    /// (refresh/settings/show-servers), then a danger-styled Sign out.
    private var userPopover: some View {
        VStack(alignment: .leading, spacing: 0) {
            VStack(alignment: .leading, spacing: 2) {
                Text(username ?? "Signed in")
                    .font(.quasarUI(size: QuasarTypeScale.base, weight: .semibold, relativeTo: .body))
                    .foregroundStyle(QuasarTheme.textPrimary)
                if let serverName {
                    Text(serverName)
                        .font(.quasarUI(size: QuasarTypeScale.xs, relativeTo: .caption2))
                        .foregroundStyle(QuasarTheme.textTertiary)
                }
            }
            .padding(QuasarSpacing.s3)

            Divider().overlay(QuasarTheme.Line.hairline)

            popoverRow("Refresh library", systemImage: "arrow.clockwise") {
                showMenu = false
                onRefresh()
            }
            popoverRow("Settings", systemImage: "gearshape") {
                showMenu = false
                onSettings()
            }
            popoverRow("Show servers", systemImage: "server.rack") {
                showMenu = false
                onShowServers()
            }

            Divider().overlay(QuasarTheme.Line.hairline)

            popoverRow("Sign out", systemImage: "rectangle.portrait.and.arrow.right", danger: true) {
                showMenu = false
                onSignOut()
            }
        }
        .frame(width: 248)
        .background(.ultraThinMaterial)
        .background(QuasarTheme.Glass.strong)
    }

    private func popoverRow(_ title: String, systemImage: String, danger: Bool = false, action: @escaping () -> Void) -> some View {
        Button(action: action) {
            HStack(spacing: QuasarSpacing.s2) {
                Image(systemName: systemImage).font(.system(size: 12))
                Text(title).font(.quasarUI(size: QuasarTypeScale.sm, relativeTo: .footnote))
                Spacer()
            }
            .foregroundStyle(danger ? QuasarTheme.State.danger.text : QuasarTheme.textPrimary)
            .padding(.horizontal, QuasarSpacing.s3)
            .padding(.vertical, 9)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .accessibilityLabel(title)
    }
}

/// A 26px (or `diameter`) circular avatar with an accent fill and up-to-two-initial monogram —
/// the topbar's `.u-ava`. Web-parity gap #14: the account-page avatar is a separate 64px
/// square-ish (`--r-panel`) shape; this is the topbar's circular one only.
struct AvatarBadge: View {
    let name: String
    var diameter: CGFloat = 26

    var body: some View {
        Circle()
            .fill(QuasarTheme.Accent.action)
            .frame(width: diameter, height: diameter)
            .overlay(
                Text(initials)
                    .font(.quasarMono(size: diameter * 0.42, weight: .semibold, relativeTo: .caption2))
                    .foregroundStyle(.white)
            )
            .accessibilityHidden(true)
    }

    private var initials: String {
        let words = name.split(separator: " ").prefix(2)
        let letters = words.compactMap { $0.first }.map(String.init)
        let joined = letters.joined().uppercased()
        return joined.isEmpty ? "?" : joined
    }
}
