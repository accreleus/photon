//! Where Android's video view goes and how often its display link ticks: the arithmetic and the
//! bookkeeping of `platform::android::Video`, with nothing of Android's in it. Compiled for
//! Android and for any target's tests, as [`super::android_rules`] is.
//!
//! The view (a `SurfaceView` behind GPUI's window) is a box in the window surface's physical
//! pixels. The system stretches a decoded picture over the whole view, so the view is the
//! *picture's* box, aspect-fit, not the session's region: what the region has left is the black
//! behind the window, and GPUI paints nothing there (`screens::session`).

use crate::model::{room, Rect};

/// A box in the physical pixels of GPUI's window surface, origin top-left. Never empty.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PxBox {
    pub left: i32,
    pub top: i32,
    pub width: i32,
    pub height: i32,
}

/// `rect` (GPUI points) at `scale` pixels per point, each edge rounded by itself, so two boxes
/// that share an edge in points share it in pixels. `None`: nothing to show there.
pub fn px_box(rect: Rect, scale: f64) -> Option<PxBox> {
    let edge = |points: f64| (points * scale).round();
    let (left, top) = (edge(rect.x), edge(rect.y));
    let (width, height) = (
        edge(rect.x + rect.width) - left,
        edge(rect.y + rect.height) - top,
    );
    let fits = |px: f64| px.abs() <= f64::from(i32::MAX / 2);
    if !(fits(left) && fits(top) && fits(width) && fits(height)) || width < 1.0 || height < 1.0 {
        return None;
    }
    Some(PxBox {
        left: left as i32,
        top: top as i32,
        width: width as i32,
        height: height as i32,
    })
}

/// What a layout changed.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Shown {
    /// Move the view here (and show it); `None`: it is there.
    pub place: Option<PxBox>,
    /// Tell the engine the region's backing size; `None`: it was told.
    pub surface: Option<(u32, u32)>,
}

/// Where the current view was last put. Layout runs every frame, and every call to the view is a
/// message to another thread and a relayout there, so only a change gets out.
#[derive(Debug, Default)]
pub struct Placement {
    /// The session's region (GPUI points) and the scale it was laid out at; `None`: hidden.
    region: Option<(Rect, f64)>,
    /// The box the HUD leaves (`room::fitted_box`), while it is not the whole region.
    fitted: Option<Rect>,
    at: Option<PxBox>,
    reported: Option<(u32, u32)>,
}

impl Placement {
    /// The region was laid out at `region`. `picture`: the decoded picture's size, once known.
    pub fn show(&mut self, region: Rect, scale: f64, picture: Option<(u32, u32)>) -> Shown {
        let Some(backing) = px_box(region, scale) else {
            return Shown::default();
        };
        if self.region != Some((region, scale)) {
            self.region = Some((region, scale));
            // The room was of the old region; `fit` follows in the same layout.
            self.fitted = None;
        }
        let size = (backing.width as u32, backing.height as u32);
        Shown {
            place: self.follow(picture),
            surface: (self.reported.replace(size) != Some(size)).then_some(size),
        }
    }

    /// The HUD leaves `fitted` of `region`. Where the view goes now, if that is new.
    pub fn fit(
        &mut self,
        region: Rect,
        fitted: Rect,
        picture: Option<(u32, u32)>,
    ) -> Option<PxBox> {
        self.fitted = (fitted != region).then_some(fitted);
        self.follow(picture)
    }

    fn follow(&mut self, picture: Option<(u32, u32)>) -> Option<PxBox> {
        let (region, scale) = self.region?;
        let room = self.fitted.unwrap_or(region);
        let at = px_box(room::picture_in(room, picture), scale)?;
        (self.at.replace(at) != Some(at)).then_some(at)
    }

    /// Whether there is a view on screen to hide. The next [`Placement::show`] places it again,
    /// at the same box too.
    pub fn hide(&mut self) -> bool {
        self.region = None;
        self.fitted = None;
        self.at.take().is_some()
    }

    /// The next [`Placement::show`] reports the backing size again: a new session attaches it.
    pub fn forget(&mut self) {
        self.reported = None;
    }
}

/// Thins the display's refreshes down to a stream's frame rate.
#[derive(Debug)]
pub struct Pacer {
    period_ns: i64,
    next_ns: Option<i64>,
}

impl Pacer {
    pub fn new(fps: f32) -> Self {
        Pacer {
            period_ns: (1e9 / f64::from(fps.max(1.0))) as i64,
            next_ns: None,
        }
    }

    /// Whether the refresh at `now_ns` ticks. A refresh a little early counts (a 60 Hz display's
    /// are never exactly 1/60 s apart), and one far too late owes no burst.
    pub fn due(&mut self, now_ns: i64) -> bool {
        let next = self.next_ns.unwrap_or(now_ns);
        if now_ns.saturating_add(self.period_ns / 4) < next {
            return false;
        }
        self.next_ns = Some(next.saturating_add(self.period_ns).max(now_ns));
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: f64, y: f64, width: f64, height: f64) -> Rect {
        Rect {
            x,
            y,
            width,
            height,
        }
    }

    fn px(left: i32, top: i32, width: i32, height: i32) -> PxBox {
        PxBox {
            left,
            top,
            width,
            height,
        }
    }

    #[test]
    fn a_box_is_its_edges_in_physical_pixels() {
        assert_eq!(
            px_box(rect(0.0, 24.0, 411.5, 800.0), 2.625),
            Some(px(0, 63, 1080, 2100))
        );
        // Two boxes that touch in points touch in pixels, whatever each one's own size rounds to.
        let row = |i: f64| px_box(rect(0.0, 10.3 * i, 10.0, 10.3), 1.5).unwrap();
        for i in 0..8 {
            let (upper, lower) = (row(f64::from(i)), row(f64::from(i + 1)));
            assert_eq!(upper.top + upper.height, lower.top, "row {i}");
        }
    }

    #[test]
    fn a_box_with_nothing_in_it_is_none() {
        assert_eq!(px_box(rect(5.0, 5.0, 0.0, 10.0), 3.0), None);
        assert_eq!(px_box(rect(5.0, 5.0, 10.0, -1.0), 3.0), None);
        assert_eq!(px_box(rect(5.0, 5.0, 0.1, 10.0), 1.0), None);
        assert_eq!(px_box(rect(f64::NAN, 0.0, 10.0, 10.0), 1.0), None);
        assert_eq!(px_box(rect(0.0, 0.0, f64::INFINITY, 10.0), 1.0), None);
    }

    /// The system stretches the picture over the view, so the view has the picture's shape.
    #[test]
    fn the_view_is_the_pictures_box_once_its_size_is_known() {
        let region = rect(0.0, 100.0, 400.0, 600.0);
        let mut placement = Placement::default();
        let shown = placement.show(region, 2.0, None);
        assert_eq!(shown.place, Some(px(0, 200, 800, 1200)));
        assert_eq!(shown.surface, Some((800, 1200)));

        let shown = placement.show(region, 2.0, Some((1920, 1080)));
        assert_eq!(shown.place, Some(px(0, 575, 800, 450)));
        assert_eq!(shown.surface, None, "the engine's region did not change");
    }

    /// Layout runs every frame: the same one again sends nothing, and the HUD's room is not lost
    /// for a frame each time the region is laid out again.
    #[test]
    fn an_unchanged_layout_sends_nothing() {
        let region = rect(0.0, 0.0, 400.0, 200.0);
        let fitted = rect(50.0, 0.0, 300.0, 150.0);
        let mut placement = Placement::default();
        assert!(placement.show(region, 1.0, None).place.is_some());
        assert_eq!(
            placement.fit(region, fitted, None),
            Some(px(50, 0, 300, 150))
        );
        assert_eq!(placement.show(region, 1.0, None), Shown::default());
        assert_eq!(placement.fit(region, fitted, None), None);
        // The HUD is gone: the picture takes the whole region back.
        assert_eq!(
            placement.fit(region, region, None),
            Some(px(0, 0, 400, 200))
        );
    }

    /// Turned on its side: the new region, not the room of the old one.
    #[test]
    fn a_new_region_drops_the_old_regions_room() {
        let mut placement = Placement::default();
        let tall = rect(0.0, 0.0, 400.0, 800.0);
        placement.show(tall, 1.0, None);
        placement.fit(tall, rect(0.0, 0.0, 400.0, 500.0), None);
        let wide = rect(0.0, 0.0, 800.0, 400.0);
        let shown = placement.show(wide, 1.0, None);
        assert_eq!(shown.place, Some(px(0, 0, 800, 400)));
        assert_eq!(shown.surface, Some((800, 400)));
    }

    /// Hiding destroys the surface, so showing at the very same box has to be sent.
    #[test]
    fn a_hidden_view_is_placed_again_at_the_same_box() {
        let region = rect(0.0, 0.0, 400.0, 200.0);
        let mut placement = Placement::default();
        assert!(!placement.hide(), "nothing is shown yet");
        placement.show(region, 1.0, None);
        assert!(placement.hide());
        assert!(!placement.hide(), "hidden once");
        assert_eq!(placement.fit(region, region, None), None, "still hidden");
        let shown = placement.show(region, 1.0, None);
        assert_eq!(shown.place, Some(px(0, 0, 400, 200)));
        assert_eq!(shown.surface, None, "the same session, the same size");
        placement.forget();
        let shown = placement.show(region, 1.0, None);
        assert_eq!((shown.place, shown.surface), (None, Some((400, 200))));
    }

    /// Which of `seconds` of a display's refreshes tick a stream's link. They come a little early
    /// and a little late.
    fn ticks(display_hz: f64, fps: f32, seconds: f64) -> Vec<i64> {
        let mut pacer = Pacer::new(fps);
        let jitter = [0, 900_000, -900_000];
        (0..(display_hz * seconds) as i64)
            .filter(|i| pacer.due((*i as f64 * 1e9 / display_hz) as i64 + jitter[*i as usize % 3]))
            .collect()
    }

    #[test]
    fn the_link_ticks_at_the_streams_rate_and_never_above_the_displays() {
        for (display, fps, expected) in [
            (60.0, 60.0, 600),
            (120.0, 60.0, 600),
            (90.0, 60.0, 600),
            (60.0, 30.0, 300),
            (60.0, 120.0, 600),
        ] {
            let counted = ticks(display, fps, 10.0).len();
            assert!(
                counted.abs_diff(expected) <= 6,
                "{fps} fps on {display} Hz: {counted} ticks in 10 s"
            );
        }
    }

    /// Where the rates divide, every tick is the same number of refreshes after the last.
    #[test]
    fn a_link_ticks_evenly_on_uneven_refreshes() {
        for (display, fps, step) in [(60.0, 60.0, 1), (120.0, 60.0, 2), (60.0, 30.0, 2)] {
            let ticks = ticks(display, fps, 10.0);
            assert!(
                ticks.windows(2).all(|pair| pair[1] - pair[0] == step),
                "{fps} fps on {display} Hz: {:?}",
                &ticks[..12]
            );
        }
    }

    #[test]
    fn a_long_pause_owes_no_burst_of_ticks() {
        let mut pacer = Pacer::new(30.0);
        assert!(pacer.due(0));
        let back = 10_000_000_000;
        assert!(pacer.due(back));
        let burst = (1..=3).filter(|i| pacer.due(back + i * 8_333_333)).count();
        assert!(burst <= 1, "{burst} ticks in the 25 ms after the pause");
    }
}
