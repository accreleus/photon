//! The `scroll_trace` report: what a real scroll does to the page (owner review 2026-11-26,
//! "smoothness feels the same, although during your automated testing scrolling looked
//! smoother"). The automated runs scrolled the page from the frame loop (`frame_trace`) or with
//! the pad; the owner scrolls with a trackpad or a mouse wheel, whose events arrive on their own
//! clock, through AppKit, into GPUI's wheel listener. This module plans such a scroll (the events
//! a trackpad fling or a wheel sends: phases, momentum, pixel or line deltas) and judges what the
//! page did with it, frame by frame. Pure arithmetic; the view (`app.rs`) posts the events
//! through the window server and records the samples.

use serde_json::{json, Map, Value};

use super::frame_trace::percentile;

/// What kind of device a trace imitates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScrollDevice {
    /// Precise (pixel) deltas: a gesture phase (began, changed…, ended) then, with
    /// `momentum`, AppKit's momentum phase (began, continued…, ended).
    Trackpad,
    /// Line deltas, no phases: a mouse wheel's notches.
    Wheel,
}

/// What a `scroll_trace` does.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScrollTraceSpec {
    pub device: ScrollDevice,
    /// Trackpad: the fingers' travel over the gesture (points; the content moves this far
    /// before the momentum). Wheel: unused.
    pub distance: f64,
    /// Trackpad: how long the fingers move (ms).
    pub gesture_ms: f64,
    /// Trackpad: whether the fling coasts on (momentum events) after the fingers lift.
    pub momentum: bool,
    /// How often the device reports (Hz): the gesture's events, and the momentum's.
    pub event_hz: f64,
    /// Wheel: notches, each `lines` lines, one every `notch_ms`.
    pub notches: u32,
    pub lines: f64,
    pub notch_ms: f64,
    /// Down the page (true) or up.
    pub down: bool,
}

impl Default for ScrollTraceSpec {
    fn default() -> Self {
        ScrollTraceSpec {
            device: ScrollDevice::Trackpad,
            distance: 600.0,
            gesture_ms: 200.0,
            momentum: true,
            event_hz: 120.0,
            notches: 20,
            lines: 3.0,
            notch_ms: 60.0,
            down: true,
        }
    }
}

/// The gesture's phase as `NSEvent.phase` reads it (`NSEventPhase`, a bit each).
pub mod phase {
    pub const NONE: u8 = 0;
    pub const BEGAN: u8 = 1;
    pub const CHANGED: u8 = 4;
    pub const ENDED: u8 = 8;

    /// The same phase as `CGEvent`'s scroll phase field takes it (`CGScrollPhase`).
    pub fn cg(phase: u8) -> i64 {
        match phase {
            BEGAN => 1,
            CHANGED => 2,
            ENDED => 4,
            _ => 0,
        }
    }
}

/// `CGMomentumScrollPhase`, the `CGEvent` field's values.
pub mod momentum {
    pub const NONE: u8 = 0;
    pub const BEGIN: u8 = 1;
    pub const CONTINUE: u8 = 2;
    pub const END: u8 = 3;
}

/// One event to post.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PlannedEvent {
    /// When, from the trace's start (seconds).
    pub at: f64,
    /// Vertical delta: points for a trackpad, lines for a wheel; negative moves the content up
    /// (the page scrolls down), as AppKit's `scrollingDeltaY` does under natural scrolling.
    pub dy: f64,
    /// The gesture's phase (`phase::*`), 0 for none.
    pub phase: u8,
    /// The momentum phase (`momentum::*`), 0 for none.
    pub momentum: u8,
}

/// AppKit's deceleration: a fling's velocity falls by this factor every millisecond
/// (`UIScrollView.DecelerationRate.normal`, 0.998, which AppKit's momentum also follows).
pub const DECELERATION_PER_MS: f64 = 0.998;

/// Momentum ends when the content moves slower than this (points a second).
const MOMENTUM_STOP: f64 = 15.0;

impl ScrollTraceSpec {
    /// The events, in order. A trackpad: a `BEGAN` with no motion, the fingers' travel spread
    /// evenly over `gesture_ms` (`CHANGED`), an `ENDED` with no motion; then, with momentum,
    /// the release velocity decaying by [`DECELERATION_PER_MS`] (`BEGIN`, `CONTINUE`…, `END`).
    /// A wheel: `notches` line deltas, no phases.
    pub fn plan(&self) -> Vec<PlannedEvent> {
        let sign = if self.down { -1.0 } else { 1.0 };
        let period = 1.0 / self.event_hz.max(1.0);
        let mut events = Vec::new();
        match self.device {
            ScrollDevice::Wheel => {
                for n in 0..self.notches {
                    events.push(PlannedEvent {
                        at: f64::from(n) * self.notch_ms / 1000.0,
                        dy: sign * self.lines,
                        phase: phase::NONE,
                        momentum: momentum::NONE,
                    });
                }
            }
            ScrollDevice::Trackpad => {
                let gesture_s = self.gesture_ms.max(1.0) / 1000.0;
                let steps = ((gesture_s / period).round() as usize).max(1);
                let step = self.distance / steps as f64;
                events.push(PlannedEvent {
                    at: 0.0,
                    dy: 0.0,
                    phase: phase::BEGAN,
                    momentum: momentum::NONE,
                });
                for n in 1..=steps {
                    events.push(PlannedEvent {
                        at: n as f64 * period,
                        dy: sign * step,
                        phase: phase::CHANGED,
                        momentum: momentum::NONE,
                    });
                }
                let lifted = (steps as f64 + 0.5) * period;
                events.push(PlannedEvent {
                    at: lifted,
                    dy: 0.0,
                    phase: phase::ENDED,
                    momentum: momentum::NONE,
                });
                if self.momentum {
                    // Points a second at release.
                    let mut velocity = self.distance / gesture_s;
                    let decay = DECELERATION_PER_MS.powf(period * 1000.0);
                    let mut at = lifted + period;
                    let mut first = true;
                    while velocity > MOMENTUM_STOP {
                        events.push(PlannedEvent {
                            at,
                            dy: sign * velocity * period,
                            phase: phase::NONE,
                            momentum: if first {
                                momentum::BEGIN
                            } else {
                                momentum::CONTINUE
                            },
                        });
                        first = false;
                        velocity *= decay;
                        at += period;
                    }
                    events.push(PlannedEvent {
                        at,
                        dy: 0.0,
                        phase: phase::NONE,
                        momentum: momentum::END,
                    });
                }
            }
        }
        events
    }
}

/// Where a synthetic scroll event is put (`scroll_synth.rs`). It is never posted to the window
/// server: it is made from a `CGEvent` and handed straight to a view of the app's own window, so
/// it cannot reach any other window or app. Made that way it has no window, and AppKit reads its
/// location as a point on the screens, from the main display's bottom-left: `locationInWindow`
/// is that point. So the `CGEvent` is given the window-local point (`at`, points from the window
/// content's top-left), written as a Quartz global point (from the main display's top-left).
/// Where the window is, and on which display, does not enter into it.
pub fn quartz_point(at: (f64, f64), content_height: f64, primary_height: f64) -> (f64, f64) {
    (at.0, primary_height - (content_height - at.1))
}

/// What AppKit reads back as a windowless event's `locationInWindow` (from the bottom-left) for a
/// `CGEvent` at Quartz global `point`.
pub fn location_in_window(point: (f64, f64), primary_height: f64) -> (f64, f64) {
    (point.0, primary_height - point.1)
}

/// One scroll event as the app's event monitor saw it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SeenEvent {
    /// When the monitor saw it (seconds, `CACurrentMediaTime`).
    pub seen: f64,
    /// The event's own timestamp (seconds, the same clock).
    pub stamp: f64,
    /// `scrollingDeltaY`.
    pub dy: f64,
    pub precise: bool,
    /// `phase` and `momentumPhase` (`NSEventPhase` bits).
    pub phase: u64,
    pub momentum: u64,
    /// `locationInWindow` (points, from the bottom-left) and `windowNumber`: where AppKit sends it.
    pub location: (f64, f64),
    pub window: isize,
}

/// One frame the view rendered while a trace ran.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SeenFrame {
    /// Its render's start (seconds, `CACurrentMediaTime`).
    pub start: f64,
    /// Its draw's end (seconds), once known.
    pub done: Option<f64>,
    /// How far the page was scrolled when it rendered (points, positive down).
    pub offset: f64,
    /// The view asked for the next frame (the page still gliding): a refresh with no frame after
    /// it is one missed, not the page at rest.
    pub asked_next: bool,
}

/// What one trace recorded.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ScrollSamples {
    pub events: Vec<SeenEvent>,
    pub frames: Vec<SeenFrame>,
    pub refresh_hz: f64,
    /// The planned events' summed delta (points for a trackpad, lines for a wheel).
    pub planned: f64,
}

fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

fn summary(values: &[f64]) -> Value {
    json!({
        "n": values.len(),
        "p50": round2(percentile(values, 0.50)),
        "p95": round2(percentile(values, 0.95)),
        "max": round2(values.iter().copied().fold(0.0, f64::max)),
    })
}

impl ScrollSamples {
    fn period(&self) -> f64 {
        1.0 / if self.refresh_hz > 0.0 {
            self.refresh_hz
        } else {
            60.0
        }
    }

    /// The frames that show the scroll: from the first frame rendered after the first event
    /// to the first frame after the page last moved (the motion's end).
    fn moving_span(&self) -> &[SeenFrame] {
        // No frame at all (the window hidden for the whole scroll): no span, not a panic on an
        // empty slice.
        let (Some(first_event), false) = (self.events.first(), self.frames.is_empty()) else {
            return &[];
        };
        let start = self
            .frames
            .iter()
            .position(|frame| frame.start >= first_event.seen)
            .unwrap_or(self.frames.len());
        let mut end = start;
        for index in start + 1..self.frames.len() {
            if (self.frames[index].offset - self.frames[index - 1].offset).abs() > 1e-3 {
                end = index;
            }
        }
        // Include the frame before the span: the first step is measured from it.
        let from = start.saturating_sub(1);
        &self.frames[from..=end.min(self.frames.len().saturating_sub(1)).max(from)]
    }

    /// The page's displacement in each display refresh over the span (points, 0 for a refresh
    /// that drew no frame or drew one that did not move): what the eye follows.
    pub fn per_refresh(&self) -> Vec<f64> {
        let span = self.moving_span();
        let Some(first) = span.first() else {
            return Vec::new();
        };
        let period = self.period();
        let slots = span.last().map_or(0, |last| {
            ((last.start - first.start) / period).round() as usize
        });
        let mut moved = vec![0.0; slots];
        for pair in span.windows(2) {
            let slot = ((pair[1].start - first.start) / period).round() as usize;
            if slot >= 1 && slot <= slots {
                moved[slot - 1] += pair[1].offset - pair[0].offset;
            }
        }
        moved
    }

    /// Judder: how far each refresh's displacement strays from the local velocity (a five-refresh
    /// moving average), as a share of the mean displacement. 0 is motion as even as the scroll
    /// itself; a refresh that drew nothing in a steady scroll, or one that moved twice as far,
    /// shows up here.
    pub fn judder(moved: &[f64]) -> f64 {
        if moved.len() < 5 {
            return 0.0;
        }
        let mean = moved.iter().map(|d| d.abs()).sum::<f64>() / moved.len() as f64;
        if mean <= 0.0 {
            return 0.0;
        }
        let mut squares = 0.0;
        let mut count = 0.0;
        for index in 2..moved.len() - 2 {
            let local = moved[index - 2..=index + 2].iter().sum::<f64>() / 5.0;
            squares += (moved[index] - local).powi(2);
            count += 1.0;
        }
        (squares / count).sqrt() / mean
    }

    /// Whether the interval from `span[index]` to `span[index + 1]` is idle rather than a drop:
    /// the frame that began it asked for no next frame (the page had landed; before the first
    /// event, the page at rest), and no event that moved anything arrived inside it more than a
    /// refresh before it ended. A trackpad's momentum tail sends whole points only
    /// (`fractional_dy` is 0 in a synthetic trace), so at its end the page lands, stands a refresh
    /// or two with nothing to draw, and the next 1-point event moves it again; that wait is not a
    /// frame the panel missed (council round 3: one such gap a fling once the page stopped
    /// drawing every refresh).
    fn idle_gap(&self, span: &[SeenFrame], index: usize) -> bool {
        let (Some(from), Some(to)) = (span.get(index), span.get(index + 1)) else {
            return false;
        };
        let still = !from.asked_next;
        let late = to.start - self.period();
        still
            && !self
                .events
                .iter()
                .any(|event| event.dy != 0.0 && event.seen > from.start && event.seen <= late)
    }

    /// Whether `event` pushes the page up (positive `dy`) while the last frame before it already
    /// drew the page at its top.
    fn pinned_at_top(&self, event: &SeenEvent) -> bool {
        event.dy > 0.0
            && self
                .frames
                .iter()
                .rev()
                .find(|frame| frame.start < event.seen)
                .is_some_and(|frame| frame.offset.abs() <= 1e-3)
    }

    /// The report.
    pub fn report(&self) -> Map<String, Value> {
        let period = self.period();
        let mut report = Map::new();
        report.insert("refresh_hz".into(), json!(self.refresh_hz));
        report.insert("period_ms".into(), json!(round2(period * 1000.0)));

        // What arrived.
        let intervals: Vec<f64> = self
            .events
            .windows(2)
            .map(|pair| (pair[1].seen - pair[0].seen) * 1000.0)
            .collect();
        let delivery: Vec<f64> = self
            .events
            .iter()
            .map(|event| (event.seen - event.stamp) * 1000.0)
            .collect();
        let momentum_dy: f64 = self
            .events
            .iter()
            .filter(|event| event.momentum != 0)
            .map(|event| event.dy)
            .sum();
        let dy: f64 = self.events.iter().map(|event| event.dy).sum();
        let distinct_dy = {
            let mut seen: Vec<i64> = self
                .events
                .iter()
                .filter(|event| event.dy != 0.0)
                .map(|event| (event.dy * 1000.0).round() as i64)
                .collect();
            seen.sort_unstable();
            seen.dedup();
            seen.len()
        };
        report.insert(
            "events".into(),
            json!({
                "n": self.events.len(),
                "precise": self.events.iter().filter(|event| event.precise).count(),
                "gesture": self.events.iter().filter(|event| event.phase != 0).count(),
                "momentum": self.events.iter().filter(|event| event.momentum != 0).count(),
                "interval_ms": summary(&intervals),
                "delivery_ms": summary(&delivery),
                "planned_dy": round2(self.planned),
                "seen_dy": round2(dy),
                "momentum_dy": round2(momentum_dy),
                "fractional_dy": self.events.iter().filter(|event| event.dy.fract().abs() > 1e-6).count(),
                "distinct_dy": distinct_dy,
                "first_location": self.events.first().map(|event| [round2(event.location.0), round2(event.location.1)]),
                "first_window": self.events.first().map(|event| event.window),
            }),
        );

        // What the page did.
        let span = self.moving_span();
        let frame_intervals: Vec<f64> = span
            .windows(2)
            .map(|pair| (pair[1].start - pair[0].start) * 1000.0)
            .collect();
        let costs: Vec<f64> = span
            .iter()
            .filter_map(|frame| frame.done.map(|done| (done - frame.start) * 1000.0))
            .collect();
        // An interval over `factor` refreshes is a drop unless it is idle ([`Self::idle_gap`]).
        let over = |factor: f64| {
            frame_intervals
                .iter()
                .enumerate()
                .filter(|(index, interval)| {
                    **interval > factor * period * 1000.0 && !self.idle_gap(span, *index)
                })
                .count()
        };
        let idle_over_2x = frame_intervals
            .iter()
            .enumerate()
            .filter(|(index, interval)| {
                **interval > 2.0 * period * 1000.0 && self.idle_gap(span, *index)
            })
            .count();
        let moved = self.per_refresh();
        let still = moved.iter().filter(|d| d.abs() < 1e-3).count();
        let travelled = match (span.first(), span.last()) {
            (Some(first), Some(last)) => last.offset - first.offset,
            _ => 0.0,
        };
        let steps: Vec<f64> = span
            .windows(2)
            .map(|pair| pair[1].offset - pair[0].offset)
            .filter(|step| step.abs() > 1e-3)
            .collect();
        let distinct_steps = {
            let mut seen: Vec<i64> = steps
                .iter()
                .map(|step| (step * 100.0).round() as i64)
                .collect();
            seen.sort_unstable();
            seen.dedup();
            seen.len()
        };
        let fractional = span
            .iter()
            .filter(|frame| (frame.offset * 2.0).fract().abs() > 1e-3)
            .count();
        // When the gesture's fingers lifted (the first momentum event): how far the page moved
        // from there.
        let lifted = self
            .events
            .iter()
            .find(|event| event.momentum != 0)
            .map(|event| event.seen);
        let coasted = lifted.and_then(|lifted| {
            let before = span.iter().rev().find(|frame| frame.start < lifted)?;
            Some(span.last()?.offset - before.offset)
        });
        let span_ms = match (span.first(), span.last()) {
            (Some(first), Some(last)) => (last.start - first.start) * 1000.0,
            _ => 0.0,
        };
        report.insert(
            "frames".into(),
            json!({
                "n": span.len(),
                "span_ms": round2(span_ms),
                "interval_ms": summary(&frame_intervals),
                "cost_ms": summary(&costs),
                "over_1_5x": over(1.5),
                "over_2x": over(2.0),
                "idle_over_2x": idle_over_2x,
                "refreshes": moved.len(),
                "still_refreshes": still,
                "coverage": if moved.is_empty() { 0.0 } else { round2(1.0 - still as f64 / moved.len() as f64) },
                "judder": round2(Self::judder(&moved)),
                "travelled_pt": round2(travelled),
                "coasted_pt": coasted.map(round2),
                "distinct_steps": distinct_steps,
                "fractional_offsets": fractional,
                "max_step_pt": round2(steps.iter().map(|step| step.abs()).fold(0.0, f64::max)),
            }),
        );

        // The gaps: the first intervals over 2 × the refresh, where each sits (ms from the
        // span's first frame), the cost of the frame that ended it, and the events that arrived
        // inside it (a gap with events in it is input the page sat on).
        let origin = span.first().map_or(0.0, |frame| frame.start);
        let gaps: Vec<Value> = span
            .windows(2)
            .enumerate()
            .filter(|(_, pair)| pair[1].start - pair[0].start > 2.0 * period)
            .take(12)
            .map(|(index, pair)| {
                let inside = self
                    .events
                    .iter()
                    .filter(|event| event.seen > pair[0].start && event.seen <= pair[1].start)
                    .count();
                json!({
                    "at_ms": round2((pair[0].start - origin) * 1000.0),
                    "interval_ms": round2((pair[1].start - pair[0].start) * 1000.0),
                    "before_cost_ms": pair[0].done.map(|done| round2((done - pair[0].start) * 1000.0)),
                    "events_inside": inside,
                    "idle": self.idle_gap(span, index),
                })
            })
            .collect();
        report.insert("gaps".into(), Value::Array(gaps));

        // Input to photon: each moving event to the end of the draw of the first frame rendered
        // after it arrived (the frame that carries its delta; it reaches the panel at the next
        // refresh), from the event's own timestamp.
        // An event that pushes the page up past its top (the page already there) moves nothing,
        // and draws nothing: its "first frame after" is whatever draws next, however much later
        // (the wheel lead-out's notches at the top read 130 to 260 ms, council round 3). Left
        // out; the bottom edge is not known here.
        let latency: Vec<f64> = self
            .events
            .iter()
            .filter(|event| event.dy != 0.0)
            .filter(|event| !self.pinned_at_top(event))
            .filter_map(|event| {
                let frame = self.frames.iter().find(|frame| frame.start >= event.seen)?;
                Some((frame.done? - event.stamp) * 1000.0)
            })
            .collect();
        report.insert("event_to_drawn_ms".into(), summary(&latency));
        report
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_trackpad_fling_moves_the_distance_then_coasts_to_a_stop() {
        let spec = ScrollTraceSpec::default();
        let plan = spec.plan();
        assert_eq!(plan.first().map(|e| e.phase), Some(phase::BEGAN));
        let gesture: f64 = plan
            .iter()
            .filter(|e| e.phase == phase::CHANGED)
            .map(|e| e.dy)
            .sum();
        assert!((gesture + spec.distance).abs() < 1e-6, "{gesture}");
        let coasting: Vec<_> = plan.iter().filter(|e| e.momentum != 0).collect();
        assert_eq!(coasting.first().map(|e| e.momentum), Some(momentum::BEGIN));
        assert_eq!(coasting.last().map(|e| e.momentum), Some(momentum::END));
        // Release at 3000 pt/s, decaying 0.998 a ms: about v0 × τ (τ ≈ 0.5 s) more.
        let coasted: f64 = coasting.iter().map(|e| e.dy).sum();
        assert!((1300.0..1600.0).contains(&-coasted), "coasted {coasted} pt");
        assert!(plan.windows(2).all(|pair| pair[1].at > pair[0].at));
    }

    #[test]
    fn a_synthetic_event_lands_on_the_window_local_point_wherever_the_window_is() {
        // GPUI reads a view point as (x, content height - y from the bottom).
        let gpui = |location: (f64, f64), content: f64| (location.0, content - location.1);
        // A 1080-point main display, a 4K one, and a window whose content is 690 or 1400 high:
        // the window's origin (off the origin, or on a second display left of or above the
        // main one) is not an input, and the point reads back the same.
        for primary in [1080.0, 2160.0] {
            for content in [690.0, 1400.0] {
                for at in [(534.0, 184.5), (0.0, 0.0), (1919.5, content - 1.0)] {
                    let point = quartz_point(at, content, primary);
                    let back = gpui(location_in_window(point, primary), content);
                    assert!(
                        (back.0 - at.0).abs() < 1e-9 && (back.1 - at.1).abs() < 1e-9,
                        "{at:?} in {content} on {primary}: read back {back:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn a_wheel_sends_its_notches_as_lines() {
        let spec = ScrollTraceSpec {
            device: ScrollDevice::Wheel,
            notches: 4,
            lines: 2.0,
            down: false,
            ..Default::default()
        };
        let plan = spec.plan();
        assert_eq!(plan.len(), 4);
        assert!(plan.iter().all(|e| e.dy == 2.0 && e.phase == 0));
    }

    fn frames(offsets: &[(f64, f64)]) -> Vec<SeenFrame> {
        offsets
            .iter()
            .map(|(start, offset)| SeenFrame {
                start: *start,
                done: Some(start + 0.002),
                offset: *offset,
                asked_next: true,
            })
            .collect()
    }

    #[test]
    fn even_motion_has_no_judder_and_a_skipped_refresh_does() {
        let period = 1.0 / 120.0;
        let event = SeenEvent {
            seen: 0.0,
            stamp: 0.0,
            dy: -10.0,
            precise: true,
            phase: 4,
            momentum: 0,
            location: (0.0, 0.0),
            window: 0,
        };
        let even: Vec<(f64, f64)> = (0..30)
            .map(|n| (0.001 + n as f64 * period, n as f64 * 10.0))
            .collect();
        let samples = ScrollSamples {
            events: vec![event],
            frames: frames(&even),
            refresh_hz: 120.0,
            planned: -300.0,
        };
        let report = samples.report();
        assert_eq!(report["frames"]["still_refreshes"], json!(0));
        assert_eq!(report["frames"]["judder"], json!(0.0));
        assert_eq!(report["frames"]["coverage"], json!(1.0));
        // The same motion delivered in pairs: a frame every other refresh, twice the step.
        let pairs: Vec<(f64, f64)> = (0..15)
            .map(|n| (0.001 + 2.0 * n as f64 * period, n as f64 * 20.0))
            .collect();
        let samples = ScrollSamples {
            frames: frames(&pairs),
            ..samples
        };
        let report = samples.report();
        assert!(report["frames"]["still_refreshes"].as_u64().unwrap() >= 13);
        assert!(report["frames"]["judder"].as_f64().unwrap() > 0.5);
        assert_eq!(report["frames"]["over_1_5x"], json!(14));
    }

    fn wheel_event(seen: f64, dy: f64) -> SeenEvent {
        SeenEvent {
            seen,
            stamp: seen,
            dy,
            precise: true,
            phase: 0,
            momentum: 4,
            location: (0.0, 0.0),
            window: 0,
        }
    }

    #[test]
    fn a_still_page_waiting_for_the_next_point_is_idle_not_a_drop() {
        let period = 1.0 / 60.0;
        // A momentum tail in whole points: the page lands at 10, stands two refreshes with no
        // event that moves it (a zero one comes), then a 1-point event is drawn at once.
        let at = |n: f64| 0.001 + n * period;
        let mut tail = frames(&[
            (at(0.0), 8.0),
            (at(1.0), 9.0),
            (at(2.0), 10.0),
            (at(3.0), 10.0),
            (at(5.5), 11.0),
        ]);
        // Landed at 10: from there no next frame is asked for.
        tail[2].asked_next = false;
        tail[3].asked_next = false;
        let samples = ScrollSamples {
            events: vec![
                wheel_event(at(0.0) - 0.002, -1.0),
                wheel_event(at(3.5), 0.0),
                wheel_event(at(4.6), -1.0),
            ],
            frames: tail.clone(),
            refresh_hz: 60.0,
            planned: -3.0,
        };
        let report = samples.report();
        assert_eq!(report["frames"]["over_2x"], json!(0));
        assert_eq!(report["frames"]["idle_over_2x"], json!(1));
        assert_eq!(report["gaps"][0]["idle"], json!(true));
        // The same wait with the page still gliding into it (a frame the panel missed) is a drop.
        let moving = frames(&[
            (at(0.0), 8.0),
            (at(1.0), 9.0),
            (at(2.0), 10.0),
            (at(4.5), 12.0),
            (at(5.5), 13.0),
        ]);
        let samples = ScrollSamples {
            frames: moving,
            ..samples.clone()
        };
        assert_eq!(samples.report()["frames"]["over_2x"], json!(1));
        // A still page whose next event came early in the wait and was drawn late: a drop.
        let samples = ScrollSamples {
            events: vec![
                wheel_event(at(0.0) - 0.002, -1.0),
                wheel_event(at(3.2), -1.0),
            ],
            frames: tail,
            ..samples
        };
        assert_eq!(samples.report()["frames"]["over_2x"], json!(1));
    }

    #[test]
    fn notches_against_the_top_are_left_out_of_the_latency() {
        let period = 1.0 / 60.0;
        let at = |n: f64| 0.001 + n * period;
        // Two notches up drawn at once, the page at the top; two more there draw nothing, and
        // the next frame (something else) comes 200 ms later.
        let samples = ScrollSamples {
            events: vec![
                wheel_event(at(0.0) - 0.004, 3.0),
                wheel_event(at(1.0) - 0.004, 3.0),
                wheel_event(at(2.5), 3.0),
                wheel_event(at(3.5), 3.0),
            ],
            frames: frames(&[(at(0.0), 74.0), (at(1.0), 0.0), (at(15.0), 0.0)]),
            refresh_hz: 60.0,
            planned: 12.0,
        };
        let latency = &samples.report()["event_to_drawn_ms"];
        assert_eq!(latency["n"], json!(2));
        assert!(latency["max"].as_f64().unwrap() < 10.0, "{latency}");
    }

    #[test]
    fn events_with_no_frame_report_an_empty_span() {
        // The window hidden for the whole scroll: events came, no frame was drawn (this panicked
        // on an empty slice in a catalogue-perf run).
        let samples = ScrollSamples {
            events: vec![SeenEvent {
                seen: 0.0,
                stamp: 0.0,
                dy: -10.0,
                precise: true,
                phase: 4,
                momentum: 0,
                location: (0.0, 0.0),
                window: 0,
            }],
            frames: Vec::new(),
            refresh_hz: 60.0,
            planned: -10.0,
        };
        let report = samples.report();
        assert_eq!(report["frames"]["n"], json!(0));
        assert!(samples.per_refresh().is_empty());
    }
}
