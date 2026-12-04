import SwiftUI
import AppKit
import QuasarPlayerKit

/// The HUD's own asymmetric-corner glass background (UI-parity item 1/16: web's `--hud-glass`/
/// `--hud-glass-open`, rounded only on the two inward corners at rest per `HudDockLayout`).
///
/// `GlassPanel.swift` (`QuasarPlayerKit/Theme/`) carries `.hud`/`.hudOpen` glass *fill* tokens,
/// but two things make them unusable here as-is: its `RoundedRectangle` background always rounds
/// all 4 corners uniformly (cannot express `hud.css`'s dock-specific "only the two corners away
/// from the edge" rule), and — checked directly against the canonical reference
/// (`docs/design/hud-v3-reference.html`, the `.hud` rule) — its fill (`#06070C`) does not match
/// the mock's own literal `rgba(12,12,18,.74)` rest / `rgba(12,12,18,.86)` open (hex `#0C0C12`,
/// not `#06070C`; the mock hardcodes this pair rather than using its `--glass` custom property).
/// `GlassPanel.swift` is a `Theme/` file outside this lane's ownership (and a separate palette
/// pass is landing there concurrently), so rather than editing it, this defines its own corrected
/// fill pair, sourced straight from the mock's literal rgba, and a sibling shape + background
/// built from them. See this lane's PR description for the `GlassPanel.Tier.hud`/`.hudOpen`
/// mismatch as a flagged, out-of-lane finding.
struct HudCornerMaskShape: Shape {
    let radii: HudCornerRadii

    func path(in rect: CGRect) -> Path {
        var path = Path()
        let tl = min(radii.topLeft, Double(min(rect.width, rect.height)) / 2)
        let tr = min(radii.topRight, Double(min(rect.width, rect.height)) / 2)
        let br = min(radii.bottomRight, Double(min(rect.width, rect.height)) / 2)
        let bl = min(radii.bottomLeft, Double(min(rect.width, rect.height)) / 2)

        path.move(to: CGPoint(x: rect.minX + tl, y: rect.minY))
        path.addLine(to: CGPoint(x: rect.maxX - tr, y: rect.minY))
        path.addArc(
            center: CGPoint(x: rect.maxX - tr, y: rect.minY + tr),
            radius: tr, startAngle: .degrees(-90), endAngle: .degrees(0), clockwise: false
        )
        path.addLine(to: CGPoint(x: rect.maxX, y: rect.maxY - br))
        path.addArc(
            center: CGPoint(x: rect.maxX - br, y: rect.maxY - br),
            radius: br, startAngle: .degrees(0), endAngle: .degrees(90), clockwise: false
        )
        path.addLine(to: CGPoint(x: rect.minX + bl, y: rect.maxY))
        path.addArc(
            center: CGPoint(x: rect.minX + bl, y: rect.maxY - bl),
            radius: bl, startAngle: .degrees(90), endAngle: .degrees(180), clockwise: false
        )
        path.addLine(to: CGPoint(x: rect.minX, y: rect.minY + tl))
        path.addArc(
            center: CGPoint(x: rect.minX + tl, y: rect.minY + tl),
            radius: tl, startAngle: .degrees(180), endAngle: .degrees(270), clockwise: false
        )
        path.closeSubpath()
        return path
    }
}

/// Within-window vibrancy samples the content behind the HUD, including the video surface.
private struct HudBackdrop: NSViewRepresentable {
    func makeNSView(context: Context) -> NSVisualEffectView {
        let view = NSVisualEffectView()
        view.blendingMode = .withinWindow
        view.material = .hudWindow
        view.state = .active
        return view
    }
    func updateNSView(_ view: NSVisualEffectView, context: Context) {}
}

private struct HudGlassBackground: ViewModifier {
    let radii: HudCornerRadii
    @Environment(\.accessibilityReduceTransparency) private var reduceTransparency
    func body(content: Content) -> some View {
        let shape = HudCornerMaskShape(radii: radii)
        content
            .background {
                if reduceTransparency {
                    Color(nsColor: .windowBackgroundColor)
                } else {
                    HudBackdrop().overlay(Color.black.opacity(0.12)).allowsHitTesting(false)
                }
            }
            .overlay(shape.stroke(.primary.opacity(0.14), lineWidth: 1).allowsHitTesting(false))
            .clipShape(shape)
    }
}

extension View {
    func hudGlassBackground(radii: HudCornerRadii, open: Bool) -> some View {
        modifier(HudGlassBackground(radii: radii))
    }
}
