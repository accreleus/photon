/// ACC-137: how much of the launch loader's edge the session HUD bar occupies, so the loader's
/// bottom-of-screen content (the retry countdown under the glyph rail) is laid out clear of it.
///
/// The HUD (`SessionShelf`) is mounted by `PlayView` for the whole pre-frame ladder and sits on
/// top of the loader, flush to its docked edge (`HudDockLayout`). The loader's status block ends
/// near the bottom edge, so a bottom-docked bar painted over it (originally the loader's Cancel
/// button, which swallowed clicks; ACC-143 removed that button, but the retry countdown shares the
/// block and must stay readable, so the inset stays).
/// The HUD stays visible during launch on purpose (its power button is the one way out during
/// launch (it cancels the launch, ACC-143), and it carries the signal/fps readout); the loader makes room instead.
///
/// Only the *collapsed* bar is reserved: an expanded shelf is something the player opened on
/// purpose and can close again.
///
/// Dependency-free (no SwiftUI) so it compiles in a bare `swiftc` self-test, same convention as
/// `HudDockLayout.swift` -- see `scripts/check/swift-tests.sh macos-loader-hud-inset`.
struct LoaderHudInsets: Equatable {
    let top: Double
    let leading: Double
    let bottom: Double
    let trailing: Double

    static let zero = LoaderHudInsets(top: 0, leading: 0, bottom: 0, trailing: 0)
}

enum LoaderHudInset {
    /// Breathing room between the bar and the loader content it clears.
    static let gap: Double = 8

    /// How far in from its docked edge the collapsed bar reaches, plus `gap`.
    static func reservedExtent(for dock: HudDock) -> Double {
        HudDockLayout.barCrossAxisExtent(for: dock) + gap
    }

    /// The loader block is centred on the orb's axis, so a side dock reserves BOTH sides
    /// (symmetric) rather than shifting the block sideways off the orb; top/bottom reserve their
    /// own edge. Nothing is reserved when the HUD is not mounted (`PlayView` mounts it only while
    /// the session exists and is not terminal) -- there is no bar to clear.
    ///
    /// The top-left lockup needs no reservation: the collapsed top bar is content-sized and
    /// centred, and a side bar is vertically centred, so neither reaches the lockup at the
    /// window's minSize (checked in the HudPreview renders).
    static func insets(for dock: HudDock, shelfShown: Bool = true) -> LoaderHudInsets {
        guard shelfShown else { return .zero }
        let r = reservedExtent(for: dock)
        switch dock {
        case .top: return LoaderHudInsets(top: r, leading: 0, bottom: 0, trailing: 0)
        case .bottom: return LoaderHudInsets(top: 0, leading: 0, bottom: r, trailing: 0)
        case .leading, .trailing: return LoaderHudInsets(top: 0, leading: r, bottom: 0, trailing: r)
        }
    }

    /// From the persisted `photon.hud.dock` string; an unknown or empty value is the HUD's own
    /// default, `.bottom` (`SessionShelf.dock`).
    static func insets(dockRaw: String, shelfShown: Bool = true) -> LoaderHudInsets {
        insets(for: HudDock(rawValue: dockRaw) ?? .bottom, shelfShown: shelfShown)
    }

    /// The status block's bottom padding: the HUD reservation replaces (not adds to) the usual
    /// margin, so the block moves up only as far as the bar needs.
    static func bottomPadding(base: Double, insets: LoaderHudInsets) -> Double {
        max(base, insets.bottom)
    }
}
