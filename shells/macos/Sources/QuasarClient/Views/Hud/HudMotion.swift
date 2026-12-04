import SwiftUI

/// The HUD's own dock-aware, multi-speed morph timing (UI-parity gap report §1.2 / item 17): web
/// runs a *different* duration/curve per property when the pill grows into the shelf, not one
/// blanket ease for the whole transition. `QuasarMotion` (the cross-cutting `console-v3.css`
/// token set in `QuasarPlayerKit/Theme/Motion.swift`) has no equivalent — this lane's ownership is
/// scoped to `GlassPanel.swift` only within that package, so these live here instead, next to the
/// one view that uses them.
///
/// Timings and curves are `hud.css`'s own, not reused from elsewhere:
///   `--hud-morph: 0.36s cubic-bezier(0.2, 0.85, 0.25, 1)` (size, on the docked axis only)
///   position (edge offset): `0.3s` of the same curve
///   `border-radius`: `0.28s ease`
///   `opacity`/`transform`: `0.25s` of the same curve
enum HudMotion {
    /// `cubic-bezier(0.2, 0.85, 0.25, 1)` — web's own morph curve, not a stock SwiftUI ease.
    private static let morphCurve = (p0x: 0.2, p0y: 0.85, p1x: 0.25, p1y: 1.0)

    private static func morph(duration: Double) -> Animation {
        .timingCurve(morphCurve.p0x, morphCurve.p0y, morphCurve.p1x, morphCurve.p1y, duration: duration)
    }

    /// Width/height on the docked axis — the pill growing into the shelf's fixed depth.
    static let size: Animation = morph(duration: 0.36)
    /// Edge offset (the shelf's position within its dock) — a faster, separate timing from size.
    static let position: Animation = morph(duration: 0.3)
    /// Corner radius easing from the rest pill's dock-specific rounding to the open shelf's flush
    /// edges. Plain `ease`, not the morph curve — `hud.css` gives radius its own `0.28s ease`.
    static let radius: Animation = .easeInOut(duration: 0.28)
    /// Opacity / auto-hide slide.
    static let opacity: Animation = morph(duration: 0.25)
}
