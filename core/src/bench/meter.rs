//! The bench meter: decoded marker readings → one-second windows and a run report.
//!
//! A port of the web client's `BenchController.measure` and `summarizeWindow`
//! (`web/src/bench/benchController.ts`, `aggregate.ts` in quasar): the same throttled search, the
//! same re-acquire rule, the same index-delta classes, the same rising-edge input match and
//! timeout, and the same `bench.window` payload keys, so a native window and a browser window can
//! sit in one table.

use crate::sync::Mutex;
use std::collections::VecDeque;
use std::sync::{Arc, PoisonError};

use serde::Serialize;
use serde_json::{json, Map, Value};

use super::marker::{
    decode_marker, DecodeOptions, DecodedMarker, LumaImage, MarkerLocation, FLAG_INPUT_ECHO,
    GRID_H, GRID_W,
};

/// One window (one `bench.window` event) per second.
pub const WINDOW_MS: f64 = 1_000.0;
/// An input with no echo after this long is abandoned (`i2p_missed`).
pub const I2P_TIMEOUT_MS: f64 = 2_000.0;
/// The least time between two full (unhinted) searches: a full search costs far more than a
/// hinted read.
pub const FULL_SEARCH_MIN_INTERVAL_MS: f64 = 250.0;
/// Hinted failures in a row before the cached location is dropped and the marker searched for
/// again (a resolution change, an app restart).
pub const REACQUIRE_AFTER_FAILURES: u32 = 15;
/// The search crop, as a fraction of the frame (the marker is anchored top-left).
pub const SEARCH_FRACTION: f64 = 0.45;
/// The search crop's floor, so a small frame still holds the marker.
pub const SEARCH_MIN_PX: usize = 512;
/// Windows kept for the report (an hour).
const MAX_WINDOWS: usize = 3_600;
/// Samples kept for the run's percentiles.
const MAX_SAMPLES: usize = 20_000;

/// The top-left region of a frame the meter wants to read, in pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Crop {
    pub width: usize,
    pub height: usize,
}

/// One closed window: the `bench.window` payload (the web client's keys).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct BenchWindow {
    pub t_start_ms: f64,
    pub t_end_ms: f64,
    /// `t_end_ms` on the host clock; `None` without a clock offset.
    pub t_end_host_ms: Option<f64>,
    /// The last decoded frame's own host time: the exact join key.
    pub last_host_time_ms: Option<f64>,
    /// Frames with readable pixels in the window, decoded or not.
    pub n: u64,
    pub decoded: u64,
    pub undecoded: u64,
    /// Frames with no readable pixels (the engine could not read them back).
    pub no_image: u64,
    pub g2g_p50_ms: Option<f64>,
    pub g2g_p95_ms: Option<f64>,
    pub g2g_max_ms: Option<f64>,
    /// Frame indices that never reached this client's present (not "dropped": the loss can be
    /// anywhere from the app to here).
    pub missing_indices: u64,
    pub duplicated: u64,
    pub reordered: u64,
    /// Input-to-photon samples completed in the window, ms.
    pub i2p_ms: Vec<f64>,
    pub i2p_missed: u64,
    pub render_w: Option<u16>,
    pub render_h: Option<u16>,
    pub offset_ms: Option<f64>,
    pub offset_unknown: bool,
}

impl BenchWindow {
    /// The trace event's payload.
    pub fn to_payload(&self) -> Map<String, Value> {
        match serde_json::to_value(self) {
            Ok(Value::Object(map)) => map,
            _ => Map::new(),
        }
    }
}

/// p50, p95, max and the sample count.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Percentiles {
    pub n: usize,
    pub p50_ms: f64,
    pub p95_ms: f64,
    pub max_ms: f64,
}

impl Percentiles {
    fn of(samples: &VecDeque<f64>) -> Option<Self> {
        if samples.is_empty() {
            return None;
        }
        let mut sorted: Vec<f64> = samples.iter().copied().collect();
        sorted.sort_by(|a, b| a.total_cmp(b));
        Some(Percentiles {
            n: sorted.len(),
            p50_ms: percentile(&sorted, 50.0)?,
            p95_ms: percentile(&sorted, 95.0)?,
            max_ms: *sorted.last()?,
        })
    }
}

/// The web client's `percentile` (`lib/stats.ts`): nearest rank on the sorted samples.
fn percentile(sorted: &[f64], p: f64) -> Option<f64> {
    if sorted.is_empty() {
        return None;
    }
    let rank = ((p / 100.0) * sorted.len() as f64).ceil() as usize;
    Some(sorted[rank.clamp(1, sorted.len()) - 1])
}

/// What the pilot's `bench` answers: the run so far.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct BenchReport {
    /// Frames offered to the meter (with pixels or not).
    pub frames: u64,
    pub decoded: u64,
    pub no_image: u64,
    /// Frames whose pixels were not read because no search was due.
    pub skipped_reads: u64,
    pub located: bool,
    pub g2g: Option<Percentiles>,
    pub i2p: Option<Percentiles>,
    pub i2p_sent: u64,
    pub i2p_missed: u64,
    pub missing_indices: u64,
    pub duplicated: u64,
    pub reordered: u64,
    pub offset_ms: Option<f64>,
    pub offset_unknown: bool,
    pub windows: usize,
    pub last_window: Option<BenchWindow>,
}

#[derive(Default)]
struct WindowAcc {
    start_ms: Option<f64>,
    frames: u64,
    decoded: u64,
    no_image: u64,
    g2g: Vec<f64>,
    last_host_time_ms: Option<f64>,
    render: Option<(u16, u16)>,
    missing: u64,
    duplicated: u64,
    reordered: u64,
    i2p: Vec<f64>,
    i2p_missed: u64,
}

/// Frames in, windows and a report out. See the module docs.
#[derive(Default)]
pub struct BenchMeter {
    location: Option<MarkerLocation>,
    fail_streak: u32,
    last_full_search_ms: Option<f64>,
    frame_size: Option<(usize, usize)>,
    crop: Option<Crop>,
    prev_index: Option<u32>,
    prev_pulse: bool,
    pending_inputs: VecDeque<f64>,
    offset_ms: Option<f64>,
    window: WindowAcc,
    windows: VecDeque<BenchWindow>,
    /// Windows closed since the last [`BenchMeter::take_new_windows`].
    fresh: Vec<BenchWindow>,
    g2g: VecDeque<f64>,
    i2p: VecDeque<f64>,
    frames: u64,
    decoded: u64,
    no_image: u64,
    skipped: u64,
    i2p_sent: u64,
    i2p_missed: u64,
    missing: u64,
    duplicated: u64,
    reordered: u64,
}

impl BenchMeter {
    pub fn new() -> Self {
        BenchMeter::default()
    }

    /// The host clock minus this client's (add it to a client stamp for host time); `None` while
    /// unmeasured, never `0`.
    pub fn set_clock_offset(&mut self, offset_ms: Option<f64>) {
        self.offset_ms = offset_ms.filter(|offset| offset.is_finite());
    }

    /// The top-left region to read from a `width` × `height` frame presented at `now_ms`, or
    /// `None` when nothing is due (no location yet and a full search ran less than
    /// [`FULL_SEARCH_MIN_INTERVAL_MS`] ago): then call [`Self::skipped`] instead of reading pixels.
    pub fn crop_for(&mut self, width: usize, height: usize, now_ms: f64) -> Option<Crop> {
        if width == 0 || height == 0 {
            return None;
        }
        if self.frame_size != Some((width, height)) {
            // Any change of the received size invalidates the cached geometry.
            self.reset_geometry();
            self.frame_size = Some((width, height));
        }
        if self.location.is_none()
            && self
                .last_full_search_ms
                .is_some_and(|last| now_ms - last < FULL_SEARCH_MIN_INTERVAL_MS)
        {
            return None;
        }
        let crop = *self.crop.get_or_insert_with(|| Crop {
            width: width.min(SEARCH_MIN_PX.max((width as f64 * SEARCH_FRACTION).round() as usize)),
            height: height
                .min(SEARCH_MIN_PX.max((height as f64 * SEARCH_FRACTION).round() as usize)),
        });
        Some(crop)
    }

    fn reset_geometry(&mut self) {
        self.location = None;
        self.crop = None;
        self.fail_streak = 0;
        self.last_full_search_ms = None;
    }

    /// A frame presented at `present_ms` whose pixels were not read ([`Self::crop_for`] said
    /// nothing was due).
    pub fn skipped(&mut self, present_ms: f64) {
        self.advance(present_ms);
        self.frames += 1;
        self.skipped += 1;
        self.window.frames += 1;
        self.expire_inputs(present_ms);
    }

    /// A frame presented at `present_ms` that had no readable pixels.
    pub fn no_image(&mut self, present_ms: f64) {
        self.advance(present_ms);
        self.frames += 1;
        self.no_image += 1;
        self.window.no_image += 1;
        self.expire_inputs(present_ms);
    }

    /// A frame presented at `present_ms`, its top-left crop (as [`Self::crop_for`] asked) in
    /// `image`.
    pub fn observe(&mut self, present_ms: f64, image: &LumaImage) {
        let options = self.decode_options(present_ms);
        let decoded = decode_marker(image, options);
        self.record(present_ms, decoded);
    }

    /// How to decode the next frame read at `now_ms`: the cached location's cheap read, or a
    /// full search (which starts the throttle's clock). The decode itself is the caller's, so it
    /// can run with no lock held ([`BenchTap::offer`]).
    pub fn decode_options(&mut self, now_ms: f64) -> DecodeOptions {
        match self.location {
            Some(location) => DecodeOptions {
                location: Some(location),
                no_search_on_hint_failure: true,
                ..DecodeOptions::default()
            },
            None => {
                self.last_full_search_ms = Some(now_ms);
                DecodeOptions::default()
            }
        }
    }

    /// A frame presented at `present_ms` whose pixels were read and decoded (`None`: no marker
    /// or a failed CRC).
    pub fn record(&mut self, present_ms: f64, decoded: Option<DecodedMarker>) {
        self.advance(present_ms);
        self.frames += 1;
        self.window.frames += 1;
        match decoded {
            Some(marker) => {
                self.fail_streak = 0;
                self.last_full_search_ms = None;
                self.location = Some(marker.location);
                self.tighten_crop(marker.location);
                let fields = marker.fields;
                let host = fields.host_time_ms as f64;
                // host ≈ client + offset: the present instant on the host clock, minus the
                // frame's own host stamp.
                let g2g = present_ms + self.offset_ms.unwrap_or(0.0) - host;
                self.decoded += 1;
                self.window.decoded += 1;
                self.window.g2g.push(g2g);
                push_bounded(&mut self.g2g, g2g);
                self.window.last_host_time_ms = Some(host);
                self.window.render = Some((fields.render_w, fields.render_h));
                self.classify_index(fields.frame_index);
                // Input-to-photon on the RISING edge of the echo, so a pulse already lit when the
                // key went out is never taken for its answer.
                let pulse = fields.event_flags & FLAG_INPUT_ECHO != 0;
                if pulse && !self.prev_pulse {
                    if let Some(sent) = self.pending_inputs.pop_front() {
                        let i2p = present_ms - sent;
                        self.window.i2p.push(i2p);
                        push_bounded(&mut self.i2p, i2p);
                    }
                }
                self.prev_pulse = pulse;
            }
            None => {
                if self.location.is_some() {
                    self.fail_streak += 1;
                    if self.fail_streak >= REACQUIRE_AFTER_FAILURES {
                        self.reset_geometry();
                    }
                }
            }
        }
        self.expire_inputs(present_ms);
    }

    fn tighten_crop(&mut self, location: MarkerLocation) {
        let cell = location.cell_size;
        let wanted_w = (location.x + GRID_W as f64 * cell + cell).ceil().max(1.0) as usize;
        let wanted_h = (location.y + GRID_H as f64 * cell + cell).ceil().max(1.0) as usize;
        let (frame_w, frame_h) = self.frame_size.unwrap_or((wanted_w, wanted_h));
        let (w, h) = (frame_w.min(wanted_w), frame_h.min(wanted_h));
        match &mut self.crop {
            Some(crop) if w < crop.width || h < crop.height => {
                *crop = Crop {
                    width: w,
                    height: h,
                }
            }
            Some(_) => {}
            None => {
                self.crop = Some(Crop {
                    width: w,
                    height: h,
                })
            }
        }
    }

    fn classify_index(&mut self, index: u32) {
        if let Some(previous) = self.prev_index {
            let delta = i64::from(index) - i64::from(previous);
            match delta {
                1 => {}
                0 => {
                    self.window.duplicated += 1;
                    self.duplicated += 1;
                }
                d if d > 1 => {
                    let missing = (d - 1) as u64;
                    self.window.missing += missing;
                    self.missing += missing;
                }
                _ => {
                    self.window.reordered += 1;
                    self.reordered += 1;
                }
            }
        }
        self.prev_index = Some(index);
    }

    /// A key went out at `sent_ms` (this client's clock): its echo is waited for.
    pub fn note_input_sent(&mut self, sent_ms: f64) {
        self.i2p_sent += 1;
        self.pending_inputs.push_back(sent_ms);
    }

    fn expire_inputs(&mut self, now_ms: f64) {
        while self
            .pending_inputs
            .front()
            .is_some_and(|sent| now_ms - sent > I2P_TIMEOUT_MS)
        {
            self.pending_inputs.pop_front();
            self.window.i2p_missed += 1;
            self.i2p_missed += 1;
        }
    }

    /// Close every window that ended before `now_ms`. A second with no frame is still a window
    /// (`n: 0`): a freeze is windows, never a gap.
    pub fn advance(&mut self, now_ms: f64) {
        let Some(mut start) = self.window.start_ms else {
            self.window.start_ms = Some(now_ms);
            return;
        };
        while now_ms >= start + WINDOW_MS {
            let end = start + WINDOW_MS;
            self.close_window(start, end);
            start = end;
            self.window.start_ms = Some(start);
        }
    }

    fn close_window(&mut self, start: f64, end: f64) {
        let acc = std::mem::take(&mut self.window);
        let mut g2g = acc.g2g;
        g2g.sort_by(|a, b| a.total_cmp(b));
        let window = BenchWindow {
            t_start_ms: start,
            t_end_ms: end,
            t_end_host_ms: self.offset_ms.map(|offset| end + offset),
            last_host_time_ms: acc.last_host_time_ms,
            n: acc.frames - acc.no_image.min(acc.frames),
            decoded: acc.decoded,
            undecoded: acc.frames - acc.no_image.min(acc.frames) - acc.decoded,
            no_image: acc.no_image,
            g2g_p50_ms: percentile(&g2g, 50.0),
            g2g_p95_ms: percentile(&g2g, 95.0),
            g2g_max_ms: g2g.last().copied(),
            missing_indices: acc.missing,
            duplicated: acc.duplicated,
            reordered: acc.reordered,
            i2p_ms: acc.i2p,
            i2p_missed: acc.i2p_missed,
            render_w: acc.render.map(|(w, _)| w),
            render_h: acc.render.map(|(_, h)| h),
            offset_ms: self.offset_ms,
            offset_unknown: self.offset_ms.is_none(),
        };
        self.fresh.push(window.clone());
        self.windows.push_back(window);
        while self.windows.len() > MAX_WINDOWS {
            self.windows.pop_front();
        }
    }

    /// The windows closed since the last call (for `bench.window` events).
    pub fn take_new_windows(&mut self) -> Vec<BenchWindow> {
        std::mem::take(&mut self.fresh)
    }

    /// Every window kept, oldest first.
    pub fn windows(&self) -> impl Iterator<Item = &BenchWindow> {
        self.windows.iter()
    }

    pub fn report(&self) -> BenchReport {
        BenchReport {
            frames: self.frames,
            decoded: self.decoded,
            no_image: self.no_image,
            skipped_reads: self.skipped,
            located: self.location.is_some(),
            g2g: Percentiles::of(&self.g2g),
            i2p: Percentiles::of(&self.i2p),
            i2p_sent: self.i2p_sent,
            i2p_missed: self.i2p_missed,
            missing_indices: self.missing,
            duplicated: self.duplicated,
            reordered: self.reordered,
            offset_ms: self.offset_ms,
            offset_unknown: self.offset_ms.is_none(),
            windows: self.windows.len(),
            last_window: self.windows.back().cloned(),
        }
    }
}

fn push_bounded(ring: &mut VecDeque<f64>, value: f64) {
    ring.push_back(value);
    while ring.len() > MAX_SAMPLES {
        ring.pop_front();
    }
}

/// A [`BenchMeter`] shared between the engine that feeds it and the shell that reads it.
#[derive(Clone, Default)]
pub struct BenchTap(Arc<Mutex<BenchMeter>>);

impl BenchTap {
    pub fn new() -> Self {
        BenchTap::default()
    }

    /// The meter, for one call.
    pub fn with<R>(&self, f: impl FnOnce(&mut BenchMeter) -> R) -> R {
        let mut meter = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        f(&mut meter)
    }

    pub fn report(&self) -> BenchReport {
        self.with(|meter| meter.report())
    }

    /// Offer one decoded frame of `width` × `height`, as an engine does from its decode thread.
    ///
    /// The lock is held only to ask what to read and to record the answer: `read` (copy the
    /// asked-for top-left crop of the frame's luma, `None` when it cannot) and the marker decode
    /// run with no lock, so a shell reading the report never waits on a pixel read. `now_ms` (the
    /// wall clock, unix ms) is read after the pixels are, so the time spent reading is inside
    /// glass-to-glass rather than taken out of it.
    pub fn offer(
        &self,
        width: usize,
        height: usize,
        now_ms: impl Fn() -> f64,
        read: impl FnOnce(Crop) -> Option<LumaImage>,
    ) {
        let asked = now_ms();
        let plan = self.with(|meter| {
            meter
                .crop_for(width, height, asked)
                .map(|crop| (crop, meter.decode_options(asked)))
        });
        let Some((crop, options)) = plan else {
            return self.with(|meter| meter.skipped(asked));
        };
        let image = read(crop);
        let present_ms = now_ms();
        match image {
            None => self.with(|meter| meter.no_image(present_ms)),
            Some(image) => {
                let decoded = decode_marker(&image, options);
                self.with(|meter| meter.record(present_ms, decoded));
            }
        }
    }

    /// The report as the pilot's `bench` answers it, with every window kept.
    pub fn report_json(&self) -> Value {
        self.with(|meter| {
            json!({
                "report": meter.report(),
                "windows": meter.windows().collect::<Vec<_>>(),
            })
        })
    }
}

impl std::fmt::Debug for BenchTap {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("BenchTap")
    }
}

impl PartialEq for BenchTap {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

#[cfg(test)]
mod tests {
    use super::super::marker::{synthetic_frame, MarkerFields};
    use super::*;

    const W: usize = 640;
    const H: usize = 360;

    /// Frame `i` at 60 fps from `t0`, painted `latency` ms before its present, echoing when asked.
    fn frame(i: u32, present: f64, latency: f64, echo: bool) -> LumaImage {
        synthetic_frame(
            &MarkerFields {
                frame_index: i,
                host_time_ms: (present - latency) as u64,
                event_flags: if echo { FLAG_INPUT_ECHO } else { 0 },
                render_w: 1280,
                render_h: 720,
                ..MarkerFields::default()
            },
            W,
            H,
            0,
            0,
            4,
        )
    }

    fn feed(meter: &mut BenchMeter, i: u32, present: f64, latency: f64, echo: bool) {
        match meter.crop_for(W, H, present) {
            Some(crop) => {
                let full = frame(i, present, latency, echo);
                let mut data = Vec::with_capacity(crop.width * crop.height);
                for y in 0..crop.height {
                    data.extend_from_slice(&full.data[y * W..y * W + crop.width]);
                }
                meter.observe(
                    present,
                    &LumaImage::new(crop.width, crop.height, data).unwrap(),
                );
            }
            None => meter.skipped(present),
        }
    }

    #[test]
    fn glass_to_glass_and_windows_from_marked_frames() {
        let mut meter = BenchMeter::new();
        let t0 = 1_735_689_600_000.0;
        for i in 0..180u32 {
            feed(
                &mut meter,
                i,
                t0 + f64::from(i) * 1000.0 / 60.0,
                40.0,
                false,
            );
        }
        let report = meter.report();
        assert_eq!(report.frames, 180);
        assert_eq!(
            report.decoded, 180,
            "located on the first frame, hinted after"
        );
        assert!(report.located);
        let g2g = report.g2g.unwrap();
        assert!((g2g.p50_ms - 40.0).abs() < 1.0, "{g2g:?}");
        assert!(report.offset_unknown);
        // Two full seconds have closed.
        let windows = meter.take_new_windows();
        assert_eq!(windows.len(), 2);
        assert_eq!(windows[0].n, 60);
        assert_eq!(windows[0].decoded, 60);
        assert_eq!(windows[0].render_w, Some(1280));
        assert!(windows[0].offset_unknown);
        assert!(meter.take_new_windows().is_empty());
        let payload = windows[0].to_payload();
        for key in [
            "t_start_ms",
            "g2g_p50_ms",
            "i2p_ms",
            "missing_indices",
            "offset_unknown",
        ] {
            assert!(payload.contains_key(key), "{key}");
        }
    }

    #[test]
    fn a_clock_offset_is_applied_and_reported() {
        let mut meter = BenchMeter::new();
        meter.set_clock_offset(Some(5.0));
        feed(&mut meter, 0, 10_000.0, 40.0, false);
        // host = present − 40 on the host's own clock; the client is 5 ms behind it.
        assert!((meter.report().g2g.unwrap().p50_ms - 45.0).abs() < 1.0);
        assert_eq!(meter.report().offset_ms, Some(5.0));
    }

    #[test]
    fn input_to_photon_matches_the_rising_echo_and_times_out() {
        let mut meter = BenchMeter::new();
        let t0 = 50_000.0;
        let at = |i: u32| t0 + f64::from(i) * 1000.0 / 60.0;
        // A pulse already lit when the key goes out is not its answer.
        feed(&mut meter, 0, at(0), 30.0, true);
        meter.note_input_sent(at(1));
        feed(&mut meter, 1, at(1), 30.0, true);
        feed(&mut meter, 2, at(2), 30.0, false);
        assert!(meter.report().i2p.is_none());
        // The rising edge four frames after the send answers it.
        feed(&mut meter, 3, at(3), 30.0, false);
        feed(&mut meter, 4, at(4), 30.0, false);
        feed(&mut meter, 5, at(5), 30.0, true);
        let i2p = meter.report().i2p.unwrap();
        assert_eq!(i2p.n, 1);
        assert!((i2p.p50_ms - 4.0 * 1000.0 / 60.0).abs() < 0.01, "{i2p:?}");
        // A key never echoed is abandoned after the timeout.
        meter.note_input_sent(at(6));
        feed(&mut meter, 6, at(6), 30.0, false);
        feed(&mut meter, 200, at(6) + I2P_TIMEOUT_MS + 1.0, 30.0, false);
        let report = meter.report();
        assert_eq!(report.i2p_missed, 1);
        assert_eq!(report.i2p_sent, 2);
        assert_eq!(report.missing_indices, 193, "frames 7..199 never arrived");
    }

    #[test]
    fn frames_with_no_marker_are_undecoded_and_the_search_is_throttled() {
        let mut meter = BenchMeter::new();
        let blank = LumaImage::new(W, H, vec![80; W * H]).unwrap();
        let mut searched = 0;
        for i in 0..60 {
            let present = 1_000.0 + f64::from(i) * 1000.0 / 60.0;
            match meter.crop_for(W, H, present) {
                Some(_) => {
                    searched += 1;
                    meter.observe(present, &blank);
                }
                None => meter.skipped(present),
            }
        }
        // One full search every 250 ms over one second: four of sixty frames are read.
        assert_eq!(searched, 4);
        meter.no_image(2_100.0);
        let window = meter.take_new_windows().remove(0);
        assert_eq!(window.decoded, 0);
        assert_eq!(window.undecoded, 60);
        assert_eq!(window.g2g_p50_ms, None);
        assert_eq!(meter.report().no_image, 1);
    }

    #[test]
    fn a_size_change_drops_the_location_and_a_quiet_second_is_still_a_window() {
        let mut meter = BenchMeter::new();
        feed(&mut meter, 0, 0.0, 30.0, false);
        assert!(meter.report().located);
        assert!(
            meter.crop_for(1280, 720, 10.0).is_some(),
            "a new size searches at once"
        );
        assert!(!meter.report().located);
        meter.advance(3_500.0);
        let windows = meter.take_new_windows();
        assert_eq!(windows.len(), 3);
        assert_eq!(windows[2].n, 0);
    }

    #[test]
    fn the_crop_starts_generous_and_shrinks_to_the_marker() {
        let mut meter = BenchMeter::new();
        let first = meter.crop_for(1920, 1080, 0.0).unwrap();
        assert_eq!(
            first,
            Crop {
                width: 864,
                height: 512
            }
        );
        feed(&mut meter, 0, 0.0, 30.0, false);
        let tight = meter.crop_for(W, H, 20.0).unwrap();
        assert_eq!(
            tight,
            Crop {
                width: 124,
                height: 80
            },
            "(30 + 1) × 4 by (19 + 1) × 4"
        );
    }

    #[test]
    fn an_offer_reads_and_decodes_outside_the_lock_and_stamps_after_the_read() {
        let tap = BenchTap::new();
        let clock = std::cell::Cell::new(1_000.0);
        let full = frame(0, 1_000.0, 30.0, false);
        tap.offer(
            W,
            H,
            || clock.get(),
            |crop| {
                // The meter is free while the pixels are read: a report does not wait.
                assert_eq!(tap.report().frames, 0);
                // The read takes 5 ms: present is after it.
                clock.set(1_005.0);
                let mut data = Vec::new();
                for y in 0..crop.height {
                    data.extend_from_slice(&full.data[y * W..y * W + crop.width]);
                }
                LumaImage::new(crop.width, crop.height, data)
            },
        );
        let report = tap.report();
        assert_eq!(report.decoded, 1);
        assert!(
            (report.g2g.unwrap().p50_ms - 35.0).abs() < 1.0,
            "{report:?}"
        );
        // A frame with no readable pixels.
        tap.offer(W, H, || 1_020.0, |_| None);
        assert_eq!(tap.report().no_image, 1);
    }

    #[test]
    fn the_tap_is_one_meter_however_it_is_cloned() {
        let tap = BenchTap::new();
        let other = tap.clone();
        assert_eq!(tap, other);
        assert_ne!(tap, BenchTap::new());
        other.with(|meter| meter.note_input_sent(1.0));
        assert_eq!(tap.report().i2p_sent, 1);
        assert!(tap.report_json()["windows"].is_array());
    }
}
