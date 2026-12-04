import CoreGraphics

/// Corner-radius scale, ported from v3 `console-v3.css` — squarer than the retired v1 scale
/// (`--r-control:4px · --r-panel:8px · --r-feature:12px · --r-pill:999px`, with the CSS's own
/// `--r-xs/-sm/-md/-lg/-xl` aliases collapsing to those same three tiers).
public enum QuasarRadius {
    /// `--r-control` / `--r-xs` / `--r-sm` — form controls, chips, small buttons.
    public static let control: CGFloat = 4
    /// `--r-panel` / `--r-md` / `--r-lg` — cards, panels, tiles.
    public static let panel: CGFloat = 8
    /// `--r-feature` / `--r-xl` — feature surfaces (login card, modals, HUD shelf corners).
    public static let feature: CGFloat = 12
    /// `--r-pill` — pills, search fields, capsule buttons.
    public static let pill: CGFloat = 999

    // v1-named aliases, retained verbatim so call sites outside the restyle scope
    // (`LatencyHUD.swift`) keep compiling against the new, squarer values.
    public static let xs: CGFloat = control
    public static let sm: CGFloat = control
    public static let md: CGFloat = panel
    public static let lg: CGFloat = panel
    public static let xl: CGFloat = feature
}
