/// SF Symbol names for the HUD's glyph set, standing in for web's hand-drawn 18×18 SVGs
/// (`hud/icons.tsx`) at the same rough stroke weight (per this lane's explicit instruction: "Use
/// SF Symbols ... for the icons listed in icons.tsx" rather than porting raw SVG paths).
///
/// Kept as a plain `enum` of `String` constants (no `SwiftUI` import) so it stays trivially
/// readable/testable alongside the rest of `Hud/` without pulling in the framework just to name
/// a symbol.
enum HudIcon {
    /// `IconTabGames` — the Games tab (console + joystick nub).
    static let tabGames = "gamecontroller"
    /// `IconTabInput` — the Controller & input tab (web's controller-body + D-pad; the closest
    /// stock glyph for "input configuration" is the sliders icon per this lane's instruction).
    static let tabInput = "slider.horizontal.3"
    /// `IconTabStats` — the Performance tab (3 ascending bars).
    static let tabStats = "chart.bar.fill"
    /// `IconTabDisplay` — reserved for the not-yet-built Display tab (core-gated; enum case kept
    /// ready per this lane's explicit instruction, see `SessionShelf.Tab`).
    static let tabDisplay = "display"

    /// `IconCapture` — crosshair/reticle.
    static let capture = "viewfinder"
    /// `IconGamepadLarge` — the Controller & input pane's big capture CTA glyph.
    static let gamepadLarge = "gamecontroller.fill"
    /// `IconMicrophone` — two states, mirroring the mock's slash-path toggle.
    static let microphoneOn = "mic.fill"
    static let microphoneOff = "mic.slash.fill"
    /// `IconFullscreen` — 4 corner brackets.
    static let fullscreen = "arrow.up.left.and.arrow.down.right"
    /// `IconChevron` — rotated per `HudDockLayout.chevronDegrees(for:open:)`.
    static let chevron = "chevron.up"
    /// `IconExit` — door + arrow; SF's `power` reads the same "stop this" intent.
    static let exit = "power"
    /// `IconHzWarn` — warning triangle for the stats pane's Hz-mismatch flag.
    static let hzWarning = "exclamationmark.triangle.fill"
    /// The Games pane's dock-position control (kept from the pre-parity shell).
    static let dockPosition = "rectangle.inset.filled"
}
