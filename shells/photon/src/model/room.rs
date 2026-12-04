//! The picture makes room for the HUD (owner review, 2026-11-25): while the HUD is drawn at its
//! dock, the video scales down, keeping its aspect, and centres in what the HUD leaves, so the HUD
//! never covers the game. When the HUD goes, the picture grows back. The change is animated over
//! `dur-fade` on `ease-out` (`photon-out`), and is instant under Reduce Motion.
//!
//! GPUI-free geometry and timing. The video view itself never changes size (no surface rebind,
//! the stream's resolution untouched): the platform scales the picture's layer into
//! [`fitted_box`], and game input maps the pointer through the same box, so an absolute position
//! lands where the picture is drawn.

use crate::design::{self, tokens};
use crate::model::hud::{Dock, Level};
use crate::model::platform::Rect;

/// How far the HUD reaches in from each edge of the video region, in points.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
#[cfg_attr(feature = "automation", derive(serde::Serialize))]
pub struct Insets {
    pub top: f64,
    pub right: f64,
    pub bottom: f64,
    pub left: f64,
}

impl Insets {
    pub const ZERO: Insets = Insets {
        top: 0.0,
        right: 0.0,
        bottom: 0.0,
        left: 0.0,
    };

    /// `depth` points in from `dock`'s edge.
    pub fn at(dock: Dock, depth: f64) -> Insets {
        let mut insets = Insets::ZERO;
        match dock {
            Dock::Top => insets.top = depth,
            Dock::Bottom => insets.bottom = depth,
            Dock::Left => insets.left = depth,
            Dock::Right => insets.right = depth,
        }
        insets
    }

    pub fn is_zero(&self) -> bool {
        *self == Insets::ZERO
    }

    /// The deepest of the four.
    pub fn depth(&self) -> f64 {
        self.top.max(self.right).max(self.bottom).max(self.left)
    }

    fn lerp(from: Insets, to: Insets, t: f64) -> Insets {
        let mix = |a: f64, b: f64| a + (b - a) * t;
        Insets {
            top: mix(from.top, to.top),
            right: mix(from.right, to.right),
            bottom: mix(from.bottom, to.bottom),
            left: mix(from.left, to.left),
        }
    }
}

/// How deep the HUD is at `level` on `dock`, from the tokens it is drawn with (`hud_view.rs`
/// lays it out at exactly these sizes): the pill and the bar float `hud-edge-inset` clear of the
/// edge; the shelf meets it, its bar on the inward face. Nothing while hidden. At most its share
/// of the region's `extent` across the dock ([`room_max`]; the region's height on a top or bottom
/// dock, its width on a side one; [`extent`]): a shelf that needs more scrolls. The shelf at its
/// token depth; [`hud_depth_fit`] fits it to its content.
pub fn hud_depth(level: Level, dock: Dock, extent: Option<f64>) -> f64 {
    hud_depth_fit(level, dock, extent, None)
}

/// [`hud_depth`] with the open shelf `shelf` points deep on a top or bottom dock (its content as
/// laid out, `hud_view` measures it: council round 2), the token depth while it is not known. A
/// side dock's shelf is the window's height and keeps its token width.
pub fn hud_depth_fit(level: Level, dock: Dock, extent: Option<f64>, shelf: Option<f64>) -> f64 {
    let bar = if dock.horizontal() {
        tokens::HUD_BAR_H
    } else {
        tokens::HUD_SIDE_W
    };
    let shelf = if dock.horizontal() {
        shelf
            .filter(|depth| depth.is_finite() && *depth > 0.0)
            .map_or(tokens::HUD_SHELF_H, |depth| depth as f32)
    } else {
        tokens::HUD_SHELF_W
    };
    let depth = f64::from(match level {
        Level::Hidden => 0.0,
        Level::Pill | Level::Bar => tokens::HUD_EDGE_INSET + bar,
        Level::Shelf => bar + shelf,
    });
    match extent.filter(|extent| extent.is_finite() && *extent > 0.0) {
        Some(extent) => depth.min(room_max(dock) * extent),
        None => depth,
    }
}

/// The largest share of the region's extent the open HUD takes on `dock`: `hud-room-max` on a top
/// or bottom dock (a shelf fitted to its content, council round 2), `hud-room-max-side` on a side
/// one.
pub fn room_max(dock: Dock) -> f64 {
    f64::from(if dock.horizontal() {
        tokens::HUD_ROOM_MAX
    } else {
        tokens::HUD_ROOM_MAX_SIDE
    })
}

/// `points` as a whole number of device pixels at `scale` (rounded, as the layout snaps a size),
/// back in points; unchanged when the scale is not known.
pub fn snap(points: f64, scale: Option<f64>) -> f64 {
    match scale.filter(|scale| scale.is_finite() && *scale > 0.0) {
        Some(scale) => (points * scale).round() / scale,
        None => points,
    }
}

/// [`hud_depth`] as the HUD is laid out at `scale`: whole device pixels, so the room the picture
/// makes ([`hud_insets_at`]) and the HUD's own edge are the same line.
pub fn hud_depth_at(level: Level, dock: Dock, extent: Option<f64>, scale: Option<f64>) -> f64 {
    hud_depth_fit_at(level, dock, extent, None, scale)
}

/// [`hud_depth_fit`] at `scale`, as [`hud_depth_at`].
pub fn hud_depth_fit_at(
    level: Level,
    dock: Dock,
    extent: Option<f64>,
    shelf: Option<f64>,
    scale: Option<f64>,
) -> f64 {
    snap(hud_depth_fit(level, dock, extent, shelf), scale)
}

/// [`hud_insets`] at `scale`, from [`hud_depth_at`].
pub fn hud_insets_at(level: Level, dock: Dock, extent: Option<f64>, scale: Option<f64>) -> Insets {
    hud_insets_fit_at(level, dock, extent, None, scale)
}

/// [`hud_insets_at`] with the shelf fitted to its content ([`hud_depth_fit`]).
pub fn hud_insets_fit_at(
    level: Level,
    dock: Dock,
    extent: Option<f64>,
    shelf: Option<f64>,
    scale: Option<f64>,
) -> Insets {
    match level {
        Level::Hidden | Level::Pill => Insets::ZERO,
        Level::Bar | Level::Shelf => {
            Insets::at(dock, hud_depth_fit_at(level, dock, extent, shelf, scale))
        }
    }
}

/// Where the HUD is drawn in the window (council round 2): window points per token point (the
/// frame's applied layout scale, `design::applied_layout_scale`: the TV form's 1.93, an iPad's
/// 1.13, 1 on the desktop) and how far in from each edge of the video region the box it is laid
/// in sits (`screens::overlay_safe`: a TV's overscan margins, the notch and the home indicator;
/// nothing in a desktop window), in window points. The room the picture makes is the HUD's
/// drawn extent from the region's edge: that inset plus its token depth at the scale.
#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(feature = "automation", derive(serde::Serialize))]
pub struct HudPlace {
    pub scale: f64,
    pub safe: Insets,
}

impl Default for HudPlace {
    fn default() -> Self {
        HudPlace::DESKTOP
    }
}

impl HudPlace {
    /// A desktop window: every token at its size, the HUD laid in the whole region.
    pub const DESKTOP: HudPlace = HudPlace {
        scale: 1.0,
        safe: Insets::ZERO,
    };

    /// Window points per token point (1 when the scale is not a usable one).
    pub fn scale(&self) -> f64 {
        if self.scale.is_finite() && self.scale > 0.0 {
            self.scale
        } else {
            1.0
        }
    }

    /// How far in from `dock`'s edge of the region the HUD's box begins, window points.
    pub fn edge(&self, dock: Dock) -> f64 {
        let edge = self.safe.on(dock);
        if edge.is_finite() {
            edge.max(0.0)
        } else {
            0.0
        }
    }
}

/// [`hud_depth_fit`] as the HUD is drawn in `place` (token points, what `hud_view` lays it out
/// at through the layout scale): at most what keeps its drawn extent from the region's edge (the
/// docked edge's inset plus the depth at the scale, window points) within its share of the
/// region's `extent` ([`room_max`]), and a whole number of device pixels at `backing` once
/// scaled. In a desktop window ([`HudPlace::DESKTOP`]) it is [`hud_depth_fit_at`].
pub fn hud_depth_in(
    level: Level,
    dock: Dock,
    extent: Option<f64>,
    shelf: Option<f64>,
    backing: Option<f64>,
    place: HudPlace,
) -> f64 {
    let cap = extent
        .filter(|extent| extent.is_finite() && *extent > 0.0)
        .map(|extent| room_max(dock) * extent - place.edge(dock));
    hud_depth_capped(level, dock, cap, shelf, backing, place)
}

/// [`hud_depth_fit`] as the HUD is drawn in `place`, its drawn extent at most `cap` window points
/// (none: the whole depth), a whole number of device pixels at `backing` once scaled; token
/// points. [`hud_depth_in`] caps it at the HUD's share of the region; the HUD in the on-screen
/// pad's pane (`touch::SessionSplit`) at what the pane leaves free.
pub fn hud_depth_capped(
    level: Level,
    dock: Dock,
    cap: Option<f64>,
    shelf: Option<f64>,
    backing: Option<f64>,
    place: HudPlace,
) -> f64 {
    let scale = place.scale();
    let drawn = hud_depth_fit(level, dock, None, shelf) * scale;
    let drawn = match cap.filter(|cap| cap.is_finite()) {
        Some(cap) => drawn.min(cap.max(0.0)),
        None => drawn,
    };
    snap(drawn, backing) / scale
}

/// The room the picture makes for the HUD at `level` on `dock` drawn in `place` (window points):
/// the open HUD's drawn extent from the region's edge, the docked edge's inset plus
/// [`hud_depth_in`] at the scale, so the picture's edge and the HUD's inward edge are one line.
/// Nothing for the pill at rest, as [`hud_insets`].
pub fn hud_insets_in(
    level: Level,
    dock: Dock,
    extent: Option<f64>,
    shelf: Option<f64>,
    backing: Option<f64>,
    place: HudPlace,
) -> Insets {
    match level {
        Level::Hidden | Level::Pill => Insets::ZERO,
        Level::Bar | Level::Shelf => Insets::at(
            dock,
            place.edge(dock)
                + hud_depth_in(level, dock, extent, shelf, backing, place) * place.scale(),
        ),
    }
}

/// The region's extent across `dock`: its height on a top or bottom dock, its width on a side one.
pub fn extent(region: Rect, dock: Dock) -> f64 {
    if dock.horizontal() {
        region.height
    } else {
        region.width
    }
}

/// The room the picture makes for the HUD at `level` on `dock`: the open HUD's depth (the bar or
/// the shelf, summoned). The pill at rest is the HUD closed: the picture is whole under it (the
/// owner's review: the video scales when the HUD opens and is full size again when it closes).
pub fn hud_insets(level: Level, dock: Dock, extent: Option<f64>) -> Insets {
    hud_insets_fit(level, dock, extent, None)
}

/// [`hud_insets`] with the shelf fitted to its content ([`hud_depth_fit`]).
pub fn hud_insets_fit(level: Level, dock: Dock, extent: Option<f64>, shelf: Option<f64>) -> Insets {
    match level {
        Level::Hidden | Level::Pill => Insets::ZERO,
        Level::Bar | Level::Shelf => Insets::at(dock, hud_depth_fit(level, dock, extent, shelf)),
    }
}

impl Insets {
    /// How far in from `dock`'s edge.
    pub fn on(&self, dock: Dock) -> f64 {
        match dock {
            Dock::Top => self.top,
            Dock::Bottom => self.bottom,
            Dock::Left => self.left,
            Dock::Right => self.right,
        }
    }
}

/// The box to scale the picture's layer into so that the picture (aspect-fit inside the box, as
/// `kCAGravityResizeAspect` and core's `VideoGeometry::picture` fit it) sits centred in what
/// `insets` leave of `region`, at its largest size there and never larger than it is with no
/// insets. The box is `region` scaled about the picture, so its own letterbox bars may reach
/// under the HUD; the picture never does. `stream` is the picture's size (the region's aspect
/// until it is known).
pub fn fitted_box(region: Rect, stream: Option<(u32, u32)>, insets: Insets) -> Rect {
    if region.width <= 0.0 || region.height <= 0.0 {
        return region;
    }
    let (sw, sh) = match stream {
        Some((w, h)) if w > 0 && h > 0 => (f64::from(w), f64::from(h)),
        _ => (region.width, region.height),
    };
    let room = Rect {
        x: region.x + insets.left,
        y: region.y + insets.top,
        width: (region.width - insets.left - insets.right).max(1.0),
        height: (region.height - insets.top - insets.bottom).max(1.0),
    };
    let full = (region.width / sw).min(region.height / sh);
    let fits = (room.width / sw).min(room.height / sh).min(full);
    let scale = fits / full;
    // The picture with no insets, and where it goes.
    let (cw, ch) = (sw * full, sh * full);
    let (cx, cy) = (
        region.x + (region.width - cw) / 2.0,
        region.y + (region.height - ch) / 2.0,
    );
    let (tw, th) = (sw * fits, sh * fits);
    let (tx, ty) = (
        room.x + (room.width - tw) / 2.0,
        room.y + (room.height - th) / 2.0,
    );
    Rect {
        x: tx - (cx - region.x) * scale,
        y: ty - (cy - region.y) * scale,
        width: region.width * scale,
        height: region.height * scale,
    }
}

/// The picture inside `bx`: aspect-fit, centred (core's `VideoGeometry::picture`).
pub fn picture_in(bx: Rect, stream: Option<(u32, u32)>) -> Rect {
    let Some((w, h)) = stream.filter(|(w, h)| *w > 0 && *h > 0) else {
        return bx;
    };
    let (sw, sh) = (f64::from(w), f64::from(h));
    let scale = (bx.width / sw).min(bx.height / sh);
    let (pw, ph) = (sw * scale, sh * scale);
    Rect {
        x: bx.x + (bx.width - pw) / 2.0,
        y: bx.y + (bx.height - ph) / 2.0,
        width: pw,
        height: ph,
    }
}

/// What one frame draws of the room's motion.
#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(feature = "automation", derive(serde::Serialize))]
pub struct RoomFrame {
    /// The insets the picture is fitted into this frame.
    pub insets: Insets,
    /// The shelf's opacity: it fades in while the room grows to open it from the bar (or from
    /// nothing), 1 otherwise; a shelf already open that grows to fit another section's content
    /// stays lit (council round 2).
    pub grow: f32,
    /// The motion is in flight: the view draws again next frame.
    pub moving: bool,
}

impl Default for RoomFrame {
    fn default() -> Self {
        RoomFrame::STILL
    }
}

impl RoomFrame {
    pub const STILL: RoomFrame = RoomFrame {
        insets: Insets::ZERO,
        grow: 1.0,
        moving: false,
    };

    /// A frame at rest at `insets`.
    pub fn at_rest(insets: Insets) -> RoomFrame {
        RoomFrame {
            insets,
            ..RoomFrame::STILL
        }
    }
}

/// How far past the bar's depth a room may be and still count as the bar (layout rounding).
const OPEN_SLACK: f64 = 0.5;

/// The bar's depth on the dock `insets` reach in from (a top or bottom one, or a side one); none
/// with no insets.
fn bar_depth(insets: Insets) -> f64 {
    if insets.top > 0.0 || insets.bottom > 0.0 {
        hud_depth(Level::Bar, Dock::Bottom, None)
    } else if insets.left > 0.0 || insets.right > 0.0 {
        hud_depth(Level::Bar, Dock::Left, None)
    } else {
        0.0
    }
}

/// The motion between two rooms, on the model's clock (ms).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RoomMotion {
    from: Insets,
    to: Insets,
    start_ms: u64,
    duration_ms: u64,
    /// How many motions have started (every new target, an instant one under Reduce Motion
    /// included): the automation driver's proof that a transition ran, however short.
    motions: u64,
    /// The shelf is opening from the bar (or from nothing), from this depth: kept across a
    /// retarget mid-flight (a section measured on its first frame retargets the opening), so
    /// its fade-in carries on from where it is rather than jumping (PR #389 review). `None`: no
    /// shelf is opening (a section switch on an open shelf, a close).
    opening_from: Option<f64>,
}

impl Default for RoomMotion {
    fn default() -> Self {
        RoomMotion {
            from: Insets::ZERO,
            to: Insets::ZERO,
            start_ms: 0,
            duration_ms: 0,
            motions: 0,
            opening_from: None,
        }
    }
}

impl RoomMotion {
    /// The motion's duration: `dur-fade` (250 ms; the brief's 200 to 260 ms).
    pub const DURATION_MS: u64 = tokens::DUR_FADE;

    /// How many motions have started so far.
    pub fn motions(&self) -> u64 {
        self.motions
    }

    /// The room it is heading to.
    pub fn target(&self) -> Insets {
        self.to
    }

    /// Head for `to` from wherever the picture is at `now_ms`; at once under `reduced` motion.
    /// The same target again changes nothing.
    pub fn retarget(&mut self, to: Insets, now_ms: u64, reduced: bool) {
        if to == self.to {
            return;
        }
        let frame = self.frame(now_ms);
        let here = frame.insets;
        // Still opening (mid-flight): it goes on opening from where it began; else it opens now
        // when it leaves from no deeper than the bar on the target's dock.
        let opening_from = match self.opening_from {
            Some(from) if frame.moving => Some(from),
            _ => (here.depth() <= bar_depth(to) + OPEN_SLACK).then_some(here.depth()),
        };
        *self = RoomMotion {
            from: here,
            to,
            start_ms: now_ms,
            duration_ms: if reduced { 0 } else { Self::DURATION_MS },
            motions: self.motions + 1,
            opening_from,
        };
    }

    /// Jump to `to` with no motion (a new session, the HUD's swap scene).
    pub fn settle(&mut self, to: Insets) {
        *self = RoomMotion {
            from: to,
            to,
            start_ms: 0,
            duration_ms: 0,
            motions: self.motions,
            opening_from: None,
        };
    }

    /// Linear progress, 0 to 1.
    fn linear(&self, now_ms: u64) -> f64 {
        if self.duration_ms == 0 {
            return 1.0;
        }
        let elapsed = now_ms.saturating_sub(self.start_ms) as f64;
        (elapsed / self.duration_ms as f64).clamp(0.0, 1.0)
    }

    /// Where the motion is at `now_ms`.
    pub fn frame(&self, now_ms: u64) -> RoomFrame {
        let linear = self.linear(now_ms);
        let eased = if linear <= 0.0 {
            0.0
        } else {
            f64::from(design::bezier(tokens::EASE_OUT, linear as f32))
        };
        let insets = if linear >= 1.0 {
            self.to
        } else {
            Insets::lerp(self.from, self.to, eased)
        };
        let moving = linear < 1.0;
        // Opening a shelf: the share of the way from where it began to open, so a retarget
        // mid-flight carries the fade on from where it is.
        let grow = match self.opening_from {
            Some(base) if moving && self.to.depth() > base => {
                ((insets.depth() - base) / (self.to.depth() - base)).clamp(0.0, 1.0) as f32
            }
            _ => 1.0,
        };
        RoomFrame {
            insets,
            grow,
            moving,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use quasar_client_core::input::VideoGeometry;

    /// The 14-hud overlap (council, 2026-11-26): a region 634 pt tall capped the shelf at
    /// 139.48 pt, the layout drew the HUD at 139.5 (snapped to device pixels) and the picture's
    /// edge sat 0.02 pt under it. At every scale the room and the HUD are now the same whole
    /// number of device pixels, which the layout's own snapping leaves where it is. (The share is
    /// 29 % since council round 2: a region 480 pt tall caps it at 139.2.)
    #[test]
    fn the_room_and_the_hud_meet_on_a_device_pixel_at_every_scale() {
        for scale in [1.0, 2.0, 1.25, 1.5, 1.75, 3.0] {
            for extent in [634.0, 700.0, 633.3, 517.77, 1000.1, 480.0, 479.9] {
                for (level, dock) in [
                    (Level::Shelf, Dock::Bottom),
                    (Level::Shelf, Dock::Top),
                    (Level::Bar, Dock::Bottom),
                    (Level::Shelf, Dock::Left),
                ] {
                    let depth = hud_depth_at(level, dock, Some(extent), Some(scale));
                    let pixels = depth * scale;
                    assert!(
                        (pixels - pixels.round()).abs() < 1e-9,
                        "{depth} pt at {scale}x is not whole pixels"
                    );
                    // What the layout does to the HUD's size: nothing.
                    assert_eq!(snap(depth, Some(scale)), depth);
                    let room = hud_insets_at(level, dock, Some(extent), Some(scale)).on(dock);
                    assert_eq!(room, depth, "the picture's edge is the HUD's edge");
                }
            }
        }
        // The case seen, at today's share: 139.2 at 2x is 278 device pixels, 139.0 pt, on both
        // sides.
        assert_eq!(
            hud_depth_at(Level::Shelf, Dock::Bottom, Some(480.0), Some(2.0)),
            139.0
        );
        // No scale known: unchanged.
        assert_eq!(snap(139.48, None), 139.48);
    }

    fn region() -> Rect {
        Rect {
            x: 0.0,
            y: 28.0,
            width: 1280.0,
            height: 720.0,
        }
    }

    fn close(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-6
    }

    fn intersects(a: Rect, b: Rect) -> bool {
        // A shared edge (to rounding) is not an overlap.
        const E: f64 = 1e-6;
        a.x + E < b.x + b.width
            && b.x + E < a.x + a.width
            && a.y + E < b.y + b.height
            && b.y + E < a.y + a.height
    }

    /// The HUD's own rectangle at `insets` (one edge band).
    fn band(region: Rect, insets: Insets) -> Rect {
        if insets.bottom > 0.0 {
            Rect {
                y: region.y + region.height - insets.bottom,
                height: insets.bottom,
                ..region
            }
        } else if insets.top > 0.0 {
            Rect {
                height: insets.top,
                ..region
            }
        } else if insets.left > 0.0 {
            Rect {
                width: insets.left,
                ..region
            }
        } else {
            Rect {
                x: region.x + region.width - insets.right,
                width: insets.right,
                ..region
            }
        }
    }

    /// No HUD, or the HUD closed to its pill: the box is the region itself.
    #[test]
    fn a_capped_depth_never_passes_its_cap() {
        let place = HudPlace {
            scale: 1.13,
            safe: Insets::ZERO,
        };
        let open = hud_depth_capped(Level::Shelf, Dock::Top, None, Some(400.0), None, place);
        assert!((open - hud_depth_fit(Level::Shelf, Dock::Top, None, Some(400.0))).abs() < 1e-9);
        let capped = hud_depth_capped(
            Level::Shelf,
            Dock::Top,
            Some(200.0),
            Some(400.0),
            None,
            place,
        );
        assert!((capped * 1.13 - 200.0).abs() < 1e-9, "{capped}");
        // `hud_depth_in` is the cap at the HUD's share of the region.
        assert_eq!(
            hud_depth_in(
                Level::Shelf,
                Dock::Top,
                Some(700.0),
                Some(400.0),
                None,
                place
            ),
            hud_depth_capped(
                Level::Shelf,
                Dock::Top,
                Some(room_max(Dock::Top) * 700.0),
                Some(400.0),
                None,
                place
            )
        );
    }

    #[test]
    fn no_insets_leave_the_region_whole() {
        let bx = fitted_box(region(), Some((1920, 1080)), Insets::ZERO);
        assert_eq!(bx, region());
        for dock in Dock::ALL {
            assert_eq!(hud_insets(Level::Pill, dock, None), Insets::ZERO);
            assert_eq!(hud_insets(Level::Hidden, dock, None), Insets::ZERO);
        }
    }

    /// On every dock and level the picture keeps its aspect, sits centred in what the HUD leaves,
    /// and never meets the HUD; it is never scaled up.
    #[test]
    fn the_picture_never_sits_under_the_hud() {
        for stream in [
            Some((1920, 1080)),
            Some((2560, 1600)),
            Some((1024, 768)),
            None,
        ] {
            for dock in Dock::ALL {
                for level in [Level::Bar, Level::Shelf] {
                    let insets = hud_insets(level, dock, Some(extent(region(), dock)));
                    let bx = fitted_box(region(), stream, insets);
                    let picture = picture_in(bx, stream);
                    let full = picture_in(region(), stream);
                    assert!(
                        !intersects(picture, band(region(), insets)),
                        "{dock:?} {level:?} {stream:?}: {picture:?}"
                    );
                    assert!(picture.width <= full.width + 1e-6);
                    assert!(
                        close(picture.width / picture.height, full.width / full.height),
                        "aspect kept"
                    );
                    // Centred in the room.
                    let room_cx = region().x
                        + insets.left
                        + (region().width - insets.left - insets.right) / 2.0;
                    let room_cy = region().y
                        + insets.top
                        + (region().height - insets.top - insets.bottom) / 2.0;
                    assert!(close(picture.x + picture.width / 2.0, room_cx));
                    assert!(close(picture.y + picture.height / 2.0, room_cy));
                    // The box keeps the region's aspect: it is the region, scaled.
                    assert!(close(
                        bx.width / bx.height,
                        region().width / region().height
                    ));
                }
            }
        }
    }

    /// Absolute pointer positions map through the scaled box: core's `VideoGeometry` given the
    /// box draws the picture where the box puts it, and a point at the picture's centre and
    /// corners lands at the stream's centre and corners.
    #[test]
    fn the_pointer_maps_through_the_scaled_picture() {
        let stream = Some((1920, 1080));
        let insets = hud_insets(Level::Shelf, Dock::Bottom, None);
        let bx = fitted_box(region(), stream, insets);
        let geometry = VideoGeometry {
            x: bx.x,
            y: bx.y,
            width: bx.width,
            height: bx.height,
            stream,
            backing_scale: 2.0,
        };
        let (px, py, pw, ph) = geometry.picture();
        let picture = picture_in(bx, stream);
        assert!(close(px, picture.x) && close(py, picture.y));
        assert!(close(pw, picture.width) && close(ph, picture.height));
        let at = |fx: f64, fy: f64| geometry.normalize(px + pw * fx, py + ph * fy).unwrap();
        let (cx, cy) = at(0.5, 0.5);
        assert!(close(cx, 0.5) && close(cy, 0.5));
        assert_eq!(at(0.0, 0.0), (0.0, 0.0));
        let (ex, ey) = at(1.0, 1.0);
        assert!(close(ex, 1.0) && close(ey, 1.0));
        // A point on the HUD (below the picture) lands on the picture's bottom edge, never past it.
        let hud_y = region().y + region().height - insets.bottom / 2.0;
        let (_, y) = geometry.normalize(px + pw / 2.0, hud_y).unwrap();
        assert_eq!(y, 1.0);
        // The same point with the HUD closed maps elsewhere: the scaled rect is what counts.
        let whole = VideoGeometry {
            x: region().x,
            y: region().y,
            width: region().width,
            height: region().height,
            ..geometry
        };
        let (_, y_whole) = whole.normalize(px + pw / 2.0, py + ph * 0.25).unwrap();
        assert!(!close(y_whole, 0.25));
        // Relative motion scales with the picture shown (more stream pixels per point).
        assert!(geometry.pixels_per_point() > whole.pixels_per_point());
    }

    /// The open HUD takes at most `hud-room-max` (29 %) of a window's shorter side on a top or
    /// bottom dock, at the smallest window the app opens at (720 pt) and the snapshots' 700.
    #[test]
    fn the_open_hud_takes_at_most_its_share() {
        for short in [700.0, 720.0, 900.0] {
            for dock in [Dock::Top, Dock::Bottom] {
                for level in [Level::Pill, Level::Bar, Level::Shelf] {
                    let share = hud_depth(level, dock, None) / short;
                    assert!(
                        share <= f64::from(tokens::HUD_ROOM_MAX),
                        "{dock:?} {level:?}: {share} of {short}"
                    );
                }
            }
        }
    }

    /// Switching sections on an open shelf moves the room to the new section's depth but never
    /// fades the shelf out and in again: only opening it from the bar does (council round 2).
    #[test]
    fn a_shelf_that_grows_to_another_section_stays_lit() {
        let bar = hud_insets(Level::Bar, Dock::Bottom, None);
        let input = hud_insets_fit(Level::Shelf, Dock::Bottom, None, Some(116.0));
        let display = hud_insets_fit(Level::Shelf, Dock::Bottom, None, Some(160.0));
        let mut motion = RoomMotion::default();
        motion.settle(bar);
        motion.retarget(input, 1000, false);
        assert!(
            motion.frame(1010).grow < 1.0,
            "opening from the bar fades in"
        );
        motion.settle(input);
        motion.retarget(display, 2000, false);
        let frame = motion.frame(2010);
        assert!(frame.moving);
        assert_eq!(frame.grow, 1.0, "a section switch keeps the shelf lit");
    }

    /// A shelf opening from the bar at its token depth, retargeted mid-flight when its section
    /// is measured on the first frame (PR #389 review): the fade carries on from where it was,
    /// never jumping to full, and reaches full when the room does.
    #[test]
    fn a_retarget_while_opening_from_the_bar_keeps_fading_in() {
        let bar = hud_insets(Level::Bar, Dock::Bottom, None);
        let token = hud_insets_fit(Level::Shelf, Dock::Bottom, None, None);
        let fitted = hud_insets_fit(Level::Shelf, Dock::Bottom, None, Some(160.0));
        let mut motion = RoomMotion::default();
        motion.settle(bar);
        motion.retarget(token, 1000, false);
        let before = motion.frame(1016).grow;
        assert!(before > 0.0 && before < 1.0, "{before}");
        motion.retarget(fitted, 1016, false);
        let after = motion.frame(1016).grow;
        assert!(after < 1.0, "no jump to full: {after}");
        assert!((after - before).abs() < 0.25, "{before} -> {after}");
        let mut last = after;
        for t in (1032..1300).step_by(16) {
            let grow = motion.frame(t).grow;
            assert!(grow + 1e-6 >= last, "never fades back: {last} -> {grow}");
            last = grow;
        }
        assert_eq!(motion.frame(1300).grow, 1.0);
        // A side dock's bar counts as its own: opening the left shelf from the left bar fades.
        let side_bar = hud_insets(Level::Bar, Dock::Left, None);
        let side = hud_insets(Level::Shelf, Dock::Left, None);
        let mut motion = RoomMotion::default();
        motion.settle(side_bar);
        motion.retarget(side, 0, false);
        assert!(motion.frame(16).grow < 1.0);
    }

    /// A top or bottom shelf is as deep as its content (council round 2), up to its share of the
    /// region; the picture never meets it at any depth; a side shelf keeps its token width; and
    /// a content depth that is not a depth is the token's.
    #[test]
    fn a_shelf_fits_its_content_up_to_its_share() {
        let region = Rect {
            x: 0.0,
            y: 0.0,
            width: 1120.0,
            height: 700.0,
        };
        let bar = f64::from(tokens::HUD_BAR_H);
        let cap = room_max(Dock::Bottom) * region.height;
        for dock in [Dock::Top, Dock::Bottom] {
            let extent = Some(extent(region, dock));
            for content in [60.0, 113.0, 164.0, 237.0, 900.0] {
                let depth = hud_depth_fit(Level::Shelf, dock, extent, Some(content));
                assert!((depth - (bar + content).min(cap)).abs() < 1e-9, "{content}");
                let insets = hud_insets_fit(Level::Shelf, dock, extent, Some(content));
                let picture = picture_in(
                    fitted_box(region, Some((1920, 1080)), insets),
                    Some((1920, 1080)),
                );
                assert!(!intersects(picture, band(region, insets)), "{content}");
            }
            for unknown in [None, Some(0.0), Some(f64::NAN), Some(-4.0)] {
                assert_eq!(
                    hud_depth_fit(Level::Shelf, dock, None, unknown),
                    hud_depth(Level::Shelf, dock, None)
                );
            }
        }
        // The fitted bar and pill ignore it; a side dock keeps its width.
        assert_eq!(
            hud_depth_fit(Level::Bar, Dock::Bottom, None, Some(237.0)),
            hud_depth(Level::Bar, Dock::Bottom, None)
        );
        assert_eq!(
            hud_depth_fit(Level::Shelf, Dock::Left, None, Some(60.0)),
            hud_depth(Level::Shelf, Dock::Left, None)
        );
        // At most 29 % of the 700 pt region: every section but Display fits whole.
        assert!(cap - bar >= 166.99, "the games shelf's two rows fit: {cap}");
    }

    /// The motion eases out from where the picture is, over `dur-fade`, the shelf fading in with it;
    /// a target changed mid-flight starts from the current place; Reduce Motion jumps.
    #[test]
    fn the_room_moves_on_the_clock() {
        let open = hud_insets(Level::Shelf, Dock::Bottom, None);
        let mut motion = RoomMotion::default();
        motion.retarget(open, 1000, false);
        let start = motion.frame(1000);
        assert_eq!(start.insets, Insets::ZERO);
        assert!(start.moving);
        assert_eq!(start.grow, 0.0);
        let mid = motion.frame(1000 + RoomMotion::DURATION_MS / 2);
        assert!(
            mid.insets.bottom > open.bottom / 2.0,
            "ease-out is past half at half time"
        );
        assert!(mid.insets.bottom < open.bottom);
        assert!(
            mid.grow > 0.0 && mid.grow < 1.0,
            "the shelf fades in as the room opens"
        );
        let end = motion.frame(1000 + RoomMotion::DURATION_MS);
        assert_eq!(end, RoomFrame::at_rest(open));
        // The same target changes nothing.
        motion.retarget(open, 5000, false);
        assert!(!motion.frame(5000).moving);
        // Closing mid-way back: from where it is, no jump.
        let mut closing = RoomMotion::default();
        closing.retarget(open, 0, false);
        let here = closing.frame(100).insets;
        closing.retarget(Insets::ZERO, 100, false);
        assert_eq!(closing.frame(100).insets, here);
        assert_eq!(closing.frame(100).grow, 1.0, "closing fades nothing in");
        assert_eq!(
            closing.frame(100 + RoomMotion::DURATION_MS).insets,
            Insets::ZERO
        );
        // Reduce Motion: at once, and it counts as a motion all the same.
        let mut reduced = RoomMotion::default();
        reduced.retarget(open, 7, true);
        assert_eq!(reduced.frame(7), RoomFrame::at_rest(open));
        assert_eq!(reduced.motions(), 1);
        // The same target is no new motion; a settle is none either.
        reduced.retarget(open, 9, true);
        reduced.settle(open);
        assert_eq!(reduced.motions(), 1);
        reduced.retarget(Insets::ZERO, 10, true);
        assert_eq!(reduced.motions(), 2);
    }

    /// A side dock's open shelf is clamped to `hud-room-max` of the region's width, like a top or
    /// bottom one is of its height, and the picture still never meets it.
    #[test]
    fn a_side_dock_is_clamped_to_its_share() {
        let region = Rect {
            x: 0.0,
            y: 0.0,
            width: 1120.0,
            height: 700.0,
        };
        let max = f64::from(tokens::HUD_ROOM_MAX_SIDE);
        for dock in [Dock::Left, Dock::Right] {
            let unclamped = hud_depth(Level::Shelf, dock, None);
            let clamped = hud_depth(Level::Shelf, dock, Some(extent(region, dock)));
            assert!(
                unclamped > max * region.width,
                "the side shelf needs clamping"
            );
            assert!((clamped - max * region.width).abs() < 1e-9);
            let insets = hud_insets(Level::Shelf, dock, Some(extent(region, dock)));
            let picture = picture_in(
                fitted_box(region, Some((1920, 1080)), insets),
                Some((1920, 1080)),
            );
            assert!(!intersects(picture, band(region, insets)));
        }
        // A bar is under the share already: unchanged.
        assert_eq!(
            hud_depth(Level::Bar, Dock::Left, Some(1120.0)),
            hud_depth(Level::Bar, Dock::Left, None)
        );
    }

    /// An empty or negative region is answered as it is (nothing to fit), and insets deeper than
    /// the region leave a picture of at least a point, never a negative one.
    #[test]
    fn degenerate_regions_do_not_break_the_fit() {
        for (w, h) in [(0.0, 0.0), (-10.0, 400.0), (400.0, -1.0)] {
            let region = Rect {
                x: 5.0,
                y: 5.0,
                width: w,
                height: h,
            };
            assert_eq!(
                fitted_box(region, Some((1920, 1080)), Insets::at(Dock::Bottom, 50.0)),
                region
            );
        }
        let tiny = Rect {
            x: 0.0,
            y: 0.0,
            width: 100.0,
            height: 60.0,
        };
        let bx = fitted_box(tiny, None, Insets::at(Dock::Bottom, 500.0));
        assert!(bx.width > 0.0 && bx.height > 0.0);
        assert_eq!(
            hud_depth(Level::Shelf, Dock::Bottom, Some(0.0)),
            hud_depth(Level::Shelf, Dock::Bottom, None)
        );
    }

    /// The fit is in points and scale-free: on a Retina display (2x) the box in pixels is the box
    /// in points, doubled.
    #[test]
    fn the_fit_is_the_same_at_any_backing_scale() {
        let scale = 2.0;
        let insets = hud_insets(Level::Shelf, Dock::Bottom, None);
        let points = fitted_box(region(), Some((2560, 1440)), insets);
        let pixels = fitted_box(
            Rect {
                x: region().x * scale,
                y: region().y * scale,
                width: region().width * scale,
                height: region().height * scale,
            },
            Some((2560, 1440)),
            Insets {
                top: insets.top * scale,
                right: insets.right * scale,
                bottom: insets.bottom * scale,
                left: insets.left * scale,
            },
        );
        for (a, b) in [
            (points.x * scale, pixels.x),
            (points.y * scale, pixels.y),
            (points.width * scale, pixels.width),
            (points.height * scale, pixels.height),
        ] {
            assert!(close(a, b), "{a} vs {b}");
        }
    }

    /// An open interrupted by a close half-way turns back from where the picture is (no jump),
    /// and lands whole after a full `dur-fade`; the shelf's fade stops at once.
    #[test]
    fn an_interrupted_open_turns_back_from_where_it_is() {
        let open = hud_insets(Level::Shelf, Dock::Bottom, None);
        let mut motion = RoomMotion::default();
        motion.retarget(open, 0, false);
        let half = RoomMotion::DURATION_MS / 2;
        let here = motion.frame(half);
        assert!(here.moving && here.insets.bottom > 0.0 && here.insets.bottom < open.bottom);
        motion.retarget(Insets::ZERO, half, false);
        let turned = motion.frame(half);
        assert_eq!(turned.insets, here.insets, "no jump at the turn");
        assert_eq!(turned.grow, 1.0);
        let later = motion.frame(half + RoomMotion::DURATION_MS / 4);
        assert!(later.insets.bottom < here.insets.bottom, "heading back");
        assert_eq!(
            motion.frame(half + RoomMotion::DURATION_MS),
            RoomFrame::at_rest(Insets::ZERO)
        );
    }

    #[test]
    fn the_motion_uses_the_motion_tokens() {
        assert!((200..=260).contains(&RoomMotion::DURATION_MS));
    }

    /// Off the desktop the HUD is drawn at the layout scale inside the safe area (a TV's
    /// overscan, the home indicator): the room on every dock is that edge's inset plus the token
    /// depth at the scale, the HUD's inward edge, and the picture fitted into it never reaches
    /// under the HUD as drawn (council round 2).
    #[test]
    fn the_room_meets_the_hud_as_drawn_in_the_safe_area_at_scale() {
        let region = Rect {
            x: 0.0,
            y: 0.0,
            width: 1920.0,
            height: 1080.0,
        };
        let place = HudPlace {
            scale: 1.93,
            safe: Insets {
                top: 60.0,
                right: 80.0,
                bottom: 21.0,
                left: 44.0,
            },
        };
        let stream = Some((1920, 1080));
        for dock in [Dock::Top, Dock::Bottom, Dock::Left, Dock::Right] {
            let across = extent(region, dock);
            let extent = Some(across);
            for level in [Level::Bar, Level::Shelf] {
                let depth = hud_depth_in(level, dock, extent, None, Some(1.0), place);
                let token = hud_depth_fit(level, dock, None, None);
                // At most its token depth at the scale, to the nearest device pixel.
                assert!(
                    depth > 0.0 && depth * place.scale <= token * place.scale + 0.5,
                    "{dock:?} {level:?}"
                );
                let insets = hud_insets_in(level, dock, extent, None, Some(1.0), place);
                let reach = insets.on(dock);
                // The HUD's inward edge, window points from the region's edge.
                let hud_edge = place.safe.on(dock) + depth * place.scale;
                assert!((reach - hud_edge).abs() < 1e-9, "{dock:?} {level:?}");
                assert!(
                    (reach - reach.round()).abs() < 1e-9,
                    "whole device pixels at 1x"
                );
                assert!(reach <= room_max(dock) * across + 1e-9);
                // Only the docked edge makes room.
                for other in [Dock::Top, Dock::Bottom, Dock::Left, Dock::Right] {
                    if other != dock {
                        assert_eq!(insets.on(other), 0.0);
                    }
                }
                let picture = picture_in(fitted_box(region, stream, insets), stream);
                let clear = match dock {
                    Dock::Top => picture.y >= region.y + hud_edge - 1e-6,
                    Dock::Bottom => {
                        picture.y + picture.height <= region.y + region.height - hud_edge + 1e-6
                    }
                    Dock::Left => picture.x >= region.x + hud_edge - 1e-6,
                    Dock::Right => {
                        picture.x + picture.width <= region.x + region.width - hud_edge + 1e-6
                    }
                };
                assert!(
                    clear,
                    "{dock:?} {level:?}: {picture:?} under the HUD at {hud_edge}"
                );
            }
            // The pill at rest makes no room, as on the desktop.
            assert_eq!(
                hud_insets_in(Level::Pill, dock, extent, None, Some(1.0), place),
                Insets::ZERO
            );
        }
    }

    /// The bar on a bottom dock of an iPhone held landscape (scale 1, the home indicator's 21 pt)
    /// reaches 21 pt further than its token depth: the picture no longer sits under it.
    #[test]
    fn the_home_indicator_inset_adds_to_the_room() {
        let place = HudPlace {
            scale: 1.0,
            safe: Insets {
                bottom: 21.0,
                ..Insets::ZERO
            },
        };
        let token = hud_depth(Level::Bar, Dock::Bottom, None);
        let insets = hud_insets_in(
            Level::Bar,
            Dock::Bottom,
            Some(402.0),
            None,
            Some(3.0),
            place,
        );
        assert!((insets.bottom - (token + 21.0)).abs() < 1e-9);
    }

    /// The share of the region is of the drawn extent, inset and all: a deep scaled shelf in a
    /// short region is cut to what leaves the picture its share, in one unit (window points).
    #[test]
    fn the_share_clamps_the_drawn_extent() {
        let place = HudPlace {
            scale: 1.93,
            safe: Insets {
                bottom: 60.0,
                ..Insets::ZERO
            },
        };
        let extent = 540.0;
        let insets = hud_insets_in(Level::Shelf, Dock::Bottom, Some(extent), None, None, place);
        let most = room_max(Dock::Bottom) * extent;
        assert!(
            (insets.bottom - most).abs() < 1e-9,
            "{} vs {most}",
            insets.bottom
        );
        let depth = hud_depth_in(Level::Shelf, Dock::Bottom, Some(extent), None, None, place);
        assert!((60.0 + depth * 1.93 - most).abs() < 1e-9);
        // An inset deeper than the share leaves the HUD no depth rather than a negative one.
        let deep = HudPlace {
            scale: 1.0,
            safe: Insets {
                bottom: 500.0,
                ..Insets::ZERO
            },
        };
        assert_eq!(
            hud_depth_in(Level::Bar, Dock::Bottom, Some(extent), None, None, deep),
            0.0
        );
    }

    /// In a desktop window the placed room is the room it always was (macOS unchanged).
    #[test]
    fn the_desktop_place_changes_nothing() {
        let desk = HudPlace::DESKTOP;
        for dock in [Dock::Top, Dock::Bottom, Dock::Left, Dock::Right] {
            for level in [Level::Hidden, Level::Pill, Level::Bar, Level::Shelf] {
                for extent in [None, Some(700.0), Some(120.0)] {
                    for backing in [None, Some(2.0)] {
                        let shelf = Some(150.0);
                        assert_eq!(
                            hud_depth_in(level, dock, extent, shelf, backing, desk),
                            hud_depth_fit_at(level, dock, extent, shelf, backing)
                        );
                        assert_eq!(
                            hud_insets_in(level, dock, extent, shelf, backing, desk),
                            hud_insets_fit_at(level, dock, extent, shelf, backing)
                        );
                    }
                }
            }
        }
    }
}
