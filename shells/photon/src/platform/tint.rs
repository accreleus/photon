//! The glass fallback's paint for a backend with no blur (the stub, iOS and tvOS): the tint alone.

use gpui::{Bounds, Pixels, Window};

/// A rounded quad in the surface's tint at its opacity, no blur.
pub fn paint_tint(style: crate::glass::Style, painted: Bounds<Pixels>, window: &mut Window) {
    let [r, g, b, a] = style.tint.to_be_bytes();
    let tint = gpui::Rgba {
        r: f32::from(r) / 255.0,
        g: f32::from(g) / 255.0,
        b: f32::from(b) / 255.0,
        a: f32::from(a) / 255.0 * style.opacity,
    };
    let [top_left, top_right, bottom_right, bottom_left] = style.radii.map(gpui::px);
    window.paint_quad(gpui::fill(painted, tint).corner_radii(gpui::Corners {
        top_left,
        top_right,
        bottom_right,
        bottom_left,
    }));
}
