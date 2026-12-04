//! Glass (§3.1, level 3) with a real backdrop blur: one function, [`glass`], that every glass
//! surface is built with (the palette, the HUD's pill, bar and shelf, the strip once a page
//! scrolls under it, the launch-options panel, the toasts).
//!
//! **How the blur is drawn** (README, "Glass"). Two paths, because what is behind a surface is
//! drawn by two different things:
//!
//! - **What GPUI drew** (the browse pages under the palette, the stage under the strip or the
//!   launch panel): a GPUI custom draw (`window.paint_custom`, the fork's `MetalCustomDraw`). It
//!   runs at the surface's place in scene order, so the drawable holds exactly what is behind the
//!   surface; `platform::macos::glass_metal` copies that region out, blurs it (box downsample,
//!   then a two-pass Gaussian), saturates it and composites tint, top edge and the rounded shape
//!   back into the drawable. No fork change: the toolkit already exposes the hook.
//! - **The stream** (under the HUD): the video is a `CAMetalLayer` in a view *below* GPUI's
//!   (`video_host`), so GPUI's drawable is clear there and has nothing to blur. Each glass
//!   surface records its rectangle ([`take_frame`]); the macOS app puts an
//!   `NSVisualEffectView` (within-window blending) between the video view and GPUI's at each one
//!   that lies over the picture (`backdrop_host`), and GPUI draws the tint over it.
//!
//! Increase Contrast or Reduce Transparency: no blur, the tint drawn opaque (`design::paint`).
//! Where the blur cannot run (iOS and tvOS for now, or a drawable that cannot be read), the
//! surface is `glass-fallback`, the no-blur look that passes every contrast bar on its own.
//!
//! **Stable interface** (consumed by the palette, HUD and other lanes): `glass(level, radii)`
//! and `glass_faded(level, radii, opacity)` return a `Div` that is already the surface (rounded,
//! `glass-border` hairline, blur, tint, top edge). Lay it out and add children as any `div`; do
//! not set its background or its corner radii (the blur's shape is `radii`). Its hairline is one
//! point on every side; a caller may recolour it (a toast's tone) or drop sides (`border_0()`
//! then `border_b_1()`, the strip). Its `position` is `relative` unless the caller sets
//! `absolute`. A shadow (`shadow_lg`) is the caller's; GPUI draws it under the whole box, so it
//! also darkens the backdrop a little.

use std::cell::RefCell;

use gpui::{canvas, div, prelude::*, Bounds, Corners, Div, Pixels, Window};

use crate::theme::{self, color, len, tokens};

/// Which glass a surface is. The blur, saturation and edge are the same for every level; the
/// tint differs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum GlassLevel {
    /// Browse glass: the palette, the strip over a scrolled stage, the launch-options panel,
    /// toasts. Tint `glass-tint` (the web's `glass-strong`).
    Surface,
    /// The in-stream HUD's pill, bar and shelf, over the picture. Tint `glass-hud-tint` (the
    /// web's `hud-glass`).
    Hud,
}

impl GlassLevel {
    /// The tint token drawn over the blurred backdrop.
    pub fn tint(self) -> u32 {
        match self {
            GlassLevel::Surface => tokens::GLASS_TINT,
            GlassLevel::Hud => tokens::GLASS_HUD_TINT,
        }
    }
}

/// How a glass surface is drawn this frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GlassLook {
    /// Blurred backdrop, saturated, tinted, with the top edge.
    Blurred,
    /// No blur available: `glass-fallback`.
    Fallback,
    /// Increase Contrast or Reduce Transparency: the tint, opaque.
    Solid,
}

/// The look for the screen being built: the system's contrast settings first, then whether this
/// platform can blur.
pub fn look() -> GlassLook {
    if theme::drawing().contrast.any() {
        GlassLook::Solid
    } else if blur_available() {
        GlassLook::Blurred
    } else {
        GlassLook::Fallback
    }
}

/// Whether this build draws the blur (macOS; `PHOTON_GLASS=off` turns it off, for measuring
/// what it costs). Read once.
pub fn blur_available() -> bool {
    crate::platform::blur_available()
}

/// A glass surface of `level` with corner `radii` (already scaled, `theme::len`): see the module
/// documentation for what the caller may and may not set on it.
pub fn glass(level: GlassLevel, radii: Corners<Pixels>) -> Div {
    glass_faded(level, radii, 1.0)
}

/// [`glass`] drawn at `opacity` (0–1): for a surface that cross-fades (the strip's glass over
/// `dur-micro`). GPUI's `opacity` does not reach the blur, so a fading surface says it here.
pub fn glass_faded(level: GlassLevel, radii: Corners<Pixels>, opacity: f32) -> Div {
    let opacity = opacity.clamp(0.0, 1.0);
    let surface = div()
        .relative()
        .rounded_tl(radii.top_left)
        .rounded_tr(radii.top_right)
        .rounded_br(radii.bottom_right)
        .rounded_bl(radii.bottom_left)
        .border_1()
        .border_color(color(tokens::GLASS_BORDER));
    match look() {
        GlassLook::Solid => surface.bg(color(level.tint())).opacity(opacity),
        GlassLook::Fallback => surface.bg(color(tokens::GLASS_FALLBACK)).opacity(opacity),
        GlassLook::Blurred => {
            let style = Style::of(level, radii, opacity);
            // The border fades with the surface; the blur and tint fade in the custom draw.
            surface
                .border_color(gpui::Rgba {
                    a: color(tokens::GLASS_BORDER).a * opacity,
                    ..color(tokens::GLASS_BORDER)
                })
                .child(
                    canvas(
                        |_, _, _| (),
                        move |bounds, (), window, _| paint(bounds, style, window),
                    )
                    // Inside the border: the hairline is the surface's own quad, drawn before.
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full(),
                )
        }
    }
}

/// What the blur draws for one surface, resolved from the tokens in the frame's appearance.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Style {
    /// Straight (not premultiplied) RGBA, as the tokens pack it.
    pub tint: u32,
    pub fallback: u32,
    pub edge: u32,
    /// Inner radii (the border's width in from the surface's), points.
    pub radii: [f32; 4],
    /// Gaussian standard deviation, points (CSS `blur()` takes the same number).
    pub blur: f32,
    pub saturate: f32,
    /// The top edge's height, points.
    pub edge_w: f32,
    pub opacity: f32,
    /// How far the surface reaches past what is painted of it, points: left, top, right,
    /// bottom. Non-zero where an ancestor's content mask (`overflow_hidden`) clips it: the draw
    /// keeps to the painted part, with the whole surface's shape.
    pub clip: [f32; 4],
    /// Over the stream, where the backdrop is the system's (`backdrop_host`): tint and edge
    /// only, no blur here.
    pub backed: bool,
}

impl Style {
    pub fn of(level: GlassLevel, radii: Corners<Pixels>, opacity: f32) -> Style {
        let hairline = f32::from(len(tokens::HAIRLINE));
        let inner = |r: Pixels| (f32::from(r) - hairline).max(0.0);
        Style {
            tint: theme::paint(level.tint()),
            fallback: theme::paint(tokens::GLASS_FALLBACK),
            edge: theme::paint(tokens::GLASS_EDGE),
            radii: [
                inner(radii.top_left),
                inner(radii.top_right),
                inner(radii.bottom_right),
                inner(radii.bottom_left),
            ],
            blur: f32::from(len(tokens::GLASS_BLUR)),
            saturate: tokens::GLASS_SATURATE,
            edge_w: f32::from(len(tokens::GLASS_EDGE_W)),
            // Quantised: the draw is cached by its style, and a fade would otherwise make one per
            // frame.
            opacity: (opacity * 64.0).round() / 64.0,
            clip: [0.0; 4],
            backed: false,
        }
    }
}

/// A surface the frame drew as glass.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Backdrop {
    /// Window coordinates, points (inside the border), clipped by the surface's ancestors.
    pub bounds: Bounds<Pixels>,
    /// Corner radii, points: top-left, top-right, bottom-right, bottom-left.
    pub radii: [f32; 4],
    /// The surface's opacity (a fade): the system backdrop's alpha.
    pub opacity: f32,
    /// Over the stream: the platform's backdrop view blurs it (`Style::backed`). Otherwise the
    /// GPUI blur reads the drawable, which must then be readable.
    pub over_video: bool,
}

// UI thread only, as `theme::DRAWING`: the glass surfaces painted since `begin_frame`, the
// frame's number, and where the shown video is (window points), set before the frame paints.
thread_local! {
    static FRAME: RefCell<Vec<Backdrop>> = const { RefCell::new(Vec::new()) };
    static FRAME_NUMBER: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    static VIDEO: std::cell::Cell<Option<Bounds<Pixels>>> = const { std::cell::Cell::new(None) };
}

/// The most surfaces kept between frames when nobody takes them (the snapshot renderer).
const FRAME_CAP: usize = 64;

/// Start a frame's list of glass surfaces (before its elements paint).
pub fn begin_frame() {
    FRAME.with(|frame| frame.borrow_mut().clear());
    FRAME_NUMBER.with(|number| number.set(number.get() + 1));
}

/// The frame being painted (counts [`begin_frame`] calls): the draw cache's clock.
pub fn frame_number() -> u64 {
    FRAME_NUMBER.with(std::cell::Cell::get)
}

/// Where the shown video is, in window points (`None`: no picture), for the frame about to paint.
/// A glass surface inside it is backed by the platform's backdrop view, not blurred by GPUI.
pub fn set_video_region(region: Option<Bounds<Pixels>>) {
    VIDEO.with(|video| video.set(region));
}

/// Whether a surface at `bounds` lies over the shown video.
fn over_video(bounds: &Bounds<Pixels>) -> bool {
    VIDEO.with(|video| {
        video.get().is_some_and(|region| {
            let inside = region.intersect(bounds);
            // Contained, give or take a point of rounding.
            f32::from(inside.size.width) >= f32::from(bounds.size.width) - 1.0
                && f32::from(inside.size.height) >= f32::from(bounds.size.height) - 1.0
        })
    })
}

/// The glass surfaces the frame painted (after its elements painted), emptying the list.
pub fn take_frame() -> Vec<Backdrop> {
    FRAME.with(|frame| std::mem::take(&mut *frame.borrow_mut()))
}

fn record(backdrop: Backdrop) {
    FRAME.with(|frame| {
        let mut frame = frame.borrow_mut();
        if frame.len() >= FRAME_CAP {
            frame.clear();
        }
        frame.push(backdrop);
    });
}

fn paint(shape: Bounds<Pixels>, style: Style, window: &mut Window) {
    if style.opacity <= 0.0 {
        return;
    }
    // What an ancestor's content mask (`overflow_hidden`, a scroll view) leaves of the surface:
    // the custom draw is handed only bounds, so the clip goes in as the shape's reach past them.
    let painted = shape.intersect(&window.content_mask().bounds);
    if f32::from(painted.size.width) <= 0.0 || f32::from(painted.size.height) <= 0.0 {
        return;
    }
    let reach = |a: Pixels, b: Pixels| (f32::from(a) - f32::from(b)).max(0.0);
    let clip = [
        reach(painted.origin.x, shape.origin.x),
        reach(painted.origin.y, shape.origin.y),
        reach(shape.bottom_right().x, painted.bottom_right().x),
        reach(shape.bottom_right().y, painted.bottom_right().y),
    ];
    let over_video = over_video(&shape);
    let style = Style {
        clip,
        backed: over_video,
        ..style
    };
    record(Backdrop {
        bounds: painted,
        radii: style.radii,
        opacity: style.opacity,
        over_video,
    });
    crate::platform::paint_glass(style, painted, window);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::design::{Appearance, Contrast};
    use crate::theme::Drawing;

    fn drawn_in(contrast: Contrast) -> GlassLook {
        theme::draw_in(Drawing {
            appearance: Appearance::Dark,
            contrast,
            reduce_motion: false,
        });
        let look = look();
        theme::draw_in(Drawing::default());
        look
    }

    /// §3.1: either contrast setting makes glass its opaque surface, never a blur.
    #[test]
    fn contrast_settings_make_glass_solid() {
        for contrast in [
            Contrast {
                increase: true,
                reduce_transparency: false,
            },
            Contrast {
                increase: false,
                reduce_transparency: true,
            },
        ] {
            assert_eq!(drawn_in(contrast), GlassLook::Solid);
        }
        assert_eq!(
            drawn_in(Contrast::default()),
            if blur_available() {
                GlassLook::Blurred
            } else {
                GlassLook::Fallback
            }
        );
    }

    /// The tints are the glass tokens, and they turn opaque under the contrast settings.
    #[test]
    fn tints_are_glass_surfaces() {
        let contrast = Contrast {
            increase: false,
            reduce_transparency: true,
        };
        for level in [GlassLevel::Surface, GlassLevel::Hud] {
            for appearance in [Appearance::Dark, Appearance::Light] {
                let solid = crate::design::paint(level.tint(), appearance, contrast);
                assert_eq!(solid & 0xff, 0xff, "{level:?} {appearance:?}");
                let clear = crate::design::paint(level.tint(), appearance, Contrast::default());
                assert!(
                    clear & 0xff < 0xff,
                    "{level:?} {appearance:?} is translucent"
                );
            }
        }
    }

    /// The blur's numbers are the tokens (§3.1: 22 pt, saturate 150 %), and the inner radii sit
    /// the hairline in from the surface's.
    #[test]
    fn style_reads_the_tokens() {
        theme::draw_in(Drawing::default());
        let style = Style::of(
            GlassLevel::Surface,
            Corners::all(len(tokens::R_FEATURE)),
            1.0,
        );
        assert_eq!(style.blur, f32::from(len(tokens::GLASS_BLUR)));
        assert_eq!(style.saturate, tokens::GLASS_SATURATE);
        assert_eq!(style.tint, theme::paint(tokens::GLASS_TINT));
        assert_eq!(style.edge, theme::paint(tokens::GLASS_EDGE));
        assert_eq!(
            style.radii[0],
            f32::from(len(tokens::R_FEATURE)) - f32::from(len(tokens::HAIRLINE))
        );
        let faded = Style::of(GlassLevel::Surface, Corners::default(), 0.333);
        assert_eq!(faded.opacity, 21.0 / 64.0);
        assert_eq!(faded.radii, [0.0; 4]);
    }

    /// A surface inside the shown video is backed by the platform's view; one reaching past it,
    /// or any surface with no video shown, is blurred by GPUI.
    #[test]
    fn surfaces_inside_the_video_are_backed() {
        use gpui::{point, px, size};
        let at = |x: f32, y: f32, w: f32, h: f32| Bounds {
            origin: point(px(x), px(y)),
            size: size(px(w), px(h)),
        };
        set_video_region(Some(at(0.0, 28.0, 1000.0, 600.0)));
        assert!(over_video(&at(100.0, 40.0, 400.0, 44.0)));
        assert!(!over_video(&at(100.0, 0.0, 400.0, 44.0)));
        set_video_region(None);
        assert!(!over_video(&at(100.0, 40.0, 400.0, 44.0)));
    }

    #[test]
    fn the_frame_list_is_taken_once() {
        begin_frame();
        record(Backdrop {
            bounds: Bounds::default(),
            radii: [0.0; 4],
            opacity: 1.0,
            over_video: false,
        });
        assert_eq!(take_frame().len(), 1);
        assert!(take_frame().is_empty());
    }
}
