//! When the Apple present worker shows which decoded frame (#330).
//!
//! The present worker owns the drawable; the decode side pushes frames and the shell's display
//! link pushes ticks. Everything that decides what a tick shows lives here, as a plain state
//! machine on explicit `Instant`s, so the rules can be tested on simulated streams and displays
//! without threads, GStreamer or a window: the worker in `apple.rs` only locks it, asks
//! [`PresentSchedule::next`], and does what it says.
//!
//! The rules:
//!
//! - **Unpaced**, a frame is presented on arrival, latest-wins.
//! - **Paced**, each display tick presents the oldest waiting frame. Up to
//!   [`PRESENT_PACED_DEPTH`] frames wait, so the two frames network and decode jitter put between
//!   two ticks are both shown instead of one overwriting the other.
//! - **Latency trim.** A backlog must not stand: with two frames waiting, a front frame older
//!   than [`TRIM_AFTER_INTERVALS`] display intervals is skipped (a counted drop), so a stream
//!   slightly faster than the display drains its extra frame as soon as it forms instead of
//!   holding a frame of latency until the queue overflows.
//! - **The display interval** is the scanout interval when the layer reports one, else the
//!   interval between the shell's display ticks (the GPUI layer reports no scanout time), clamped
//!   to [`MIN_DISPLAY_INTERVAL`]..=[`MAX_DISPLAY_INTERVAL`], learnt from the last
//!   [`INTERVAL_WINDOW`] ticks, and relearnt after a stall.
//! - **A miss** is a tick with no frame **when a frame was due**: a 60 fps stream on a 120 Hz
//!   display leaves every other tick empty by design, and that is not a miss.
//! - **No ticks, no hang.** A paced schedule whose ticks stop (the shell's display link stopped
//!   without turning pacing off, or pacing was armed before the first tick) presents on arrival
//!   once no tick has come for [`TICK_WATCHDOG`].

use crate::timing::{Duration, Instant};
use std::collections::VecDeque;

use crate::media_shared::present::PresentFrame;

/// How many decoded frames may wait for the display while presentation is paced.
pub(crate) const PRESENT_PACED_DEPTH: usize = 2;

/// Ticks that may be owed to the worker at once (it was busy when they came).
pub(crate) const PRESENT_PENDING_TICK_CAP: u32 = 3;

/// With [`PRESENT_PACED_DEPTH`] frames waiting, the front one is skipped once it is older than
/// this many display intervals. One interval is the normal wait for a frame that arrived just
/// after a tick. The three quarters on top are jitter allowance: a backlog that only absorbs
/// arrival jitter (±6 ms at 60 Hz, a 12 ms window) never ages past it, so it costs no drop,
/// while a backlog that keeps growing (a stream above the display rate) is trimmed after about
/// three quarters of an interval of drift instead of only when the queue overflows. Lower, and
/// every jittered frame that crosses a tick boundary costs a drop and a repeated picture, which
/// is the judder this queue exists to remove.
pub(crate) const TRIM_AFTER_INTERVALS: f64 = 1.75;

/// The shortest display interval believed: 240 Hz.
pub(crate) const MIN_DISPLAY_INTERVAL: Duration = Duration::from_micros(4_166);

/// The longest display interval believed: 24 Hz. A longer gap between ticks is a stall (the
/// window was occluded, the link paused), not a refresh rate, and restarts the learning.
pub(crate) const MAX_DISPLAY_INTERVAL: Duration = Duration::from_micros(41_667);

/// How many recent tick (and frame) intervals the median is taken over. Small enough that a
/// refresh-rate change is followed within a few ticks.
pub(crate) const INTERVAL_WINDOW: usize = 8;

/// The longest gap between frames that still counts toward the stream's cadence.
const MAX_FRAME_INTERVAL: Duration = Duration::from_millis(250);

/// How long a paced schedule waits for a tick before presenting on arrival.
pub(crate) const TICK_WATCHDOG: Duration = Duration::from_millis(100);

/// What the worker does next.
#[derive(Debug)]
pub(crate) enum ScheduleStep {
    /// Present `frame`. `paced` is false for a free-running present (unpaced, or the watchdog).
    /// `skipped` are the ages of the older frames dropped to reach it (latency trim, or the
    /// watchdog's catch-up to the newest).
    Present {
        frame: PresentFrame,
        paced: bool,
        skipped: Vec<Duration>,
    },
    /// A paced tick with nothing to show. `missed` when a frame was due by then.
    IdleTick { missed: bool },
    /// Nothing to do. Wake again after the duration if one is given (the watchdog), else when
    /// notified.
    Wait(Option<Duration>),
}

/// A running median over the last [`INTERVAL_WINDOW`] intervals between events.
#[derive(Debug, Default)]
struct Cadence {
    last: Option<Instant>,
    intervals: VecDeque<Duration>,
}

impl Cadence {
    /// Record an event at `now`. A gap longer than `stall` restarts the learning: whatever the
    /// rate was before the stall, the median must not average across it.
    fn record(&mut self, now: Instant, stall: Duration) {
        if let Some(last) = self.last {
            let gap = now.saturating_duration_since(last);
            if gap > stall {
                self.intervals.clear();
            } else if !gap.is_zero() {
                if self.intervals.len() == INTERVAL_WINDOW {
                    self.intervals.pop_front();
                }
                self.intervals.push_back(gap);
            }
        }
        self.last = Some(now);
    }

    /// The median interval, once three have been seen.
    fn median(&self) -> Option<Duration> {
        if self.intervals.len() < 3 {
            return None;
        }
        let mut sorted: Vec<Duration> = self.intervals.iter().copied().collect();
        sorted.sort_unstable();
        Some(sorted[sorted.len() / 2])
    }

    fn reset(&mut self) {
        self.last = None;
        self.intervals.clear();
    }
}

/// The frames, ticks and pacing state between the decode side and the present worker.
#[derive(Default)]
pub(crate) struct PresentSchedule {
    frames: VecDeque<PresentFrame>,
    paced: bool,
    pending_ticks: u32,
    ticks: Cadence,
    arrivals: Cadence,
    /// Frames discarded outside a present (pacing turned off with a backlog), not yet reported.
    discarded: u64,
}

impl PresentSchedule {
    pub(crate) fn paced(&self) -> bool {
        self.paced
    }

    /// How many frames wait. Test use.
    #[cfg(test)]
    pub(crate) fn depth(&self) -> usize {
        self.frames.len()
    }

    /// Queue `frame`, arrived at `now`. Returns how many waiting frames were discarded to make
    /// room: each a real stale-frame drop.
    pub(crate) fn push(&mut self, frame: PresentFrame, now: Instant) -> u64 {
        self.arrivals.record(now, MAX_FRAME_INTERVAL);
        let depth = if self.paced { PRESENT_PACED_DEPTH } else { 1 };
        let mut evicted = 0;
        while self.frames.len() >= depth {
            self.frames.pop_front();
            evicted += 1;
        }
        self.frames.push_back(frame);
        evicted
    }

    /// Turn pacing on or off. Off trims the backlog to the newest frame (presenting on arrival
    /// again, a backlog would only add latency); the frames trimmed are counted in
    /// [`Self::take_discarded`]. Either way the tick cadence is relearnt: the next ticks may come
    /// from a different display link.
    pub(crate) fn set_paced(&mut self, enabled: bool) {
        self.paced = enabled;
        self.ticks.reset();
        if !enabled {
            self.pending_ticks = 0;
            while self.frames.len() > 1 {
                self.frames.pop_front();
                self.discarded += 1;
            }
        }
    }

    /// Frames discarded since the last call that no present reported.
    pub(crate) fn take_discarded(&mut self) -> u64 {
        std::mem::take(&mut self.discarded)
    }

    /// A display tick at `now`. Ignored unpaced.
    pub(crate) fn tick(&mut self, now: Instant) -> bool {
        if !self.paced {
            return false;
        }
        self.ticks.record(now, MAX_DISPLAY_INTERVAL);
        self.pending_ticks = (self.pending_ticks + 1).min(PRESENT_PENDING_TICK_CAP);
        true
    }

    /// The display interval: `scanout` when the layer reports one, else the tick cadence;
    /// clamped either way. `None` until one is known.
    pub(crate) fn display_interval(&self, scanout: Option<Duration>) -> Option<Duration> {
        scanout
            .filter(|interval| !interval.is_zero())
            .or_else(|| self.ticks.median())
            .map(|interval| interval.clamp(MIN_DISPLAY_INTERVAL, MAX_DISPLAY_INTERVAL))
    }

    /// The stream's frame interval, from the arrivals. `None` until one is known.
    pub(crate) fn frame_interval(&self) -> Option<Duration> {
        self.arrivals.median()
    }

    /// What to do at `now`. `scanout` is the layer's own scanout interval, if it reports one.
    pub(crate) fn next(&mut self, now: Instant, scanout: Option<Duration>) -> ScheduleStep {
        if !self.paced {
            return match self.frames.pop_back() {
                Some(frame) => {
                    let skipped = self.drain_ages(now);
                    ScheduleStep::Present {
                        frame,
                        paced: false,
                        skipped,
                    }
                }
                None => ScheduleStep::Wait(None),
            };
        }

        // No tick for a while, with a frame waiting: present it rather than hold the picture.
        let since_tick = self
            .ticks
            .last
            .map(|last| now.saturating_duration_since(last));
        if !self.frames.is_empty() && since_tick.is_none_or(|since| since >= TICK_WATCHDOG) {
            let frame = self.frames.pop_back().expect("a frame is waiting");
            let skipped = self.drain_ages(now);
            self.pending_ticks = 0;
            return ScheduleStep::Present {
                frame,
                paced: false,
                skipped,
            };
        }

        if self.pending_ticks == 0 {
            let wake = (!self.frames.is_empty())
                .then(|| TICK_WATCHDOG.saturating_sub(since_tick.unwrap_or_default()));
            return ScheduleStep::Wait(wake);
        }
        self.pending_ticks -= 1;

        if self.frames.is_empty() {
            return ScheduleStep::IdleTick {
                missed: self.frame_was_due(now, scanout),
            };
        }
        let mut skipped = Vec::new();
        if let Some(interval) = self.display_interval(scanout) {
            let trim_after = interval.mul_f64(TRIM_AFTER_INTERVALS);
            while self.frames.len() >= PRESENT_PACED_DEPTH {
                let age = self
                    .frames
                    .front()
                    .map(|frame| now.saturating_duration_since(frame.timings.decoded_at))
                    .unwrap_or_default();
                if age <= trim_after {
                    break;
                }
                self.frames.pop_front();
                skipped.push(age);
            }
        }
        let frame = self.frames.pop_front().expect("a frame is waiting");
        ScheduleStep::Present {
            frame,
            paced: true,
            skipped,
        }
    }

    /// Whether a frame was due at `now`: the last one arrived more than a frame interval ago,
    /// plus half a display interval of slack (a frame landing just after this tick is on time
    /// for the next one). Unknown cadence: not a miss.
    fn frame_was_due(&self, now: Instant, scanout: Option<Duration>) -> bool {
        let (Some(last), Some(frame_interval)) = (self.arrivals.last, self.frame_interval()) else {
            return false;
        };
        let slack = self
            .display_interval(scanout)
            .map_or(Duration::ZERO, |interval| interval / 2);
        now.saturating_duration_since(last) > frame_interval + slack
    }

    /// Drop every waiting frame, returning their ages at `now`.
    fn drain_ages(&mut self, now: Instant) -> Vec<Duration> {
        self.frames
            .drain(..)
            .map(|frame| now.saturating_duration_since(frame.timings.decoded_at))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media_shared::present::FramePixels;

    fn frame(decoded_at: Instant) -> PresentFrame {
        let mut frame = PresentFrame::from_pixels(FramePixels::Nv12 {
            width: 2,
            height: 2,
            y: vec![0; 4],
            uv: vec![128; 2],
        });
        frame.timings.decoded_at = decoded_at;
        frame
    }

    /// What a simulated stream and display did.
    #[derive(Debug, Default)]
    struct Run {
        /// Frames discarded by a push into a full queue.
        evicted: u64,
        /// Frames skipped by the latency trim or the watchdog.
        skipped: u64,
        presented: u64,
        /// Ticks with nothing to show, and of those, the ones counted as misses.
        idle: u64,
        missed: u64,
        /// Frames left waiting right after each paced present, summed (for the mean depth).
        depth_after_present: u64,
        /// The oldest a presented frame was.
        max_age: Duration,
        /// Presents the watchdog made.
        unpaced: u64,
    }

    /// Frames arriving at `arrivals_us`, display ticks at `ticks_us`, both in µs from a common
    /// origin; the worker's decision taken at every event, as the real worker does on notify.
    fn run(arrivals_us: &[u64], ticks_us: &[u64]) -> Run {
        let base = Instant::now();
        let at = |us: u64| base + Duration::from_micros(us);
        let mut schedule = PresentSchedule::default();
        schedule.set_paced(true);
        let mut out = Run::default();
        // The display stops ticking shortly after the stream ends, so the stream's end is not
        // read as a run of missed frames.
        let end = arrivals_us.iter().max().copied().unwrap_or(0) + 40_000;
        let mut events: Vec<(u64, bool)> = arrivals_us
            .iter()
            .map(|&us| (us, true))
            .chain(
                ticks_us
                    .iter()
                    .filter(|&&us| us <= end)
                    .map(|&us| (us, false)),
            )
            .collect();
        // A tick and an arrival at the same instant: the frame first.
        events.sort_by_key(|&(us, is_frame)| (us, !is_frame));
        for (us, is_frame) in events {
            let now = at(us);
            if is_frame {
                out.evicted += schedule.push(frame(now), now);
            } else {
                schedule.tick(now);
            }
            loop {
                match schedule.next(now, None) {
                    ScheduleStep::Present {
                        frame,
                        paced,
                        skipped,
                    } => {
                        out.presented += 1;
                        out.skipped += skipped.len() as u64;
                        out.max_age = out.max_age.max(now - frame.timings.decoded_at);
                        if paced {
                            out.depth_after_present += schedule.depth() as u64;
                        } else {
                            out.unpaced += 1;
                        }
                    }
                    ScheduleStep::IdleTick { missed } => {
                        out.idle += 1;
                        out.missed += u64::from(missed);
                    }
                    ScheduleStep::Wait(_) => break,
                }
            }
        }
        out
    }

    fn every(start_us: u64, interval_us: f64, count: usize) -> Vec<u64> {
        (0..count)
            .map(|index| start_us + (index as f64 * interval_us).round() as u64)
            .collect()
    }

    /// A deterministic jitter of ±`spread_us` on each timestamp, sorted again.
    fn jittered(times: &[u64], spread_us: u64, mut seed: u64) -> Vec<u64> {
        let mut out: Vec<u64> = times
            .iter()
            .map(|&us| {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                let offset = (seed % (2 * spread_us + 1)) as i64 - spread_us as i64;
                (us as i64 + offset) as u64
            })
            .collect();
        out.sort_unstable();
        out
    }

    #[test]
    fn a_jittered_60_fps_stream_on_60_hz_shows_every_frame() {
        let arrivals = jittered(
            &every(100_000, 16_666.7, 3_600),
            6_000,
            0x2545_f491_4f6c_dd1d,
        );
        for phase in [0, 4_000, 8_333, 12_500, 16_000] {
            let ticks = every(phase, 16_666.7, 3_620);
            let run = run(&arrivals, &ticks);
            assert_eq!(
                run.evicted + run.skipped,
                0,
                "phase {phase}: no drop ({run:?})"
            );
            assert_eq!(run.presented, arrivals.len() as u64, "phase {phase}");
            // Only before the queue first holds a frame can a late one miss its tick.
            assert!(run.missed <= 1, "phase {phase}: {run:?}");
            // And the backlog that absorbs the jitter is at most the one frame.
            assert!(
                run.depth_after_present <= run.presented,
                "phase {phase}: {run:?}"
            );
        }
    }

    #[test]
    fn a_stream_slightly_faster_than_the_display_keeps_latency_bounded() {
        // 60.05 fps on 59.94 Hz: one frame too many about every 9 s. The trim drains it as it
        // forms, so the queue holds at most one frame on average and no frame waits past the
        // trim threshold plus the tick it was shown on.
        let frame_us = 1e6 / 60.05;
        let tick_us = 1e6 / 59.94;
        let arrivals = every(100_000, frame_us, 60 * 60);
        let ticks = every(3_000, tick_us, 60 * 60 + 60);
        let run = run(&arrivals, &ticks);
        let paced_presents = run.presented - run.unpaced;
        let mean_depth = run.depth_after_present as f64 / paced_presents as f64;
        assert!(mean_depth <= 1.0, "mean depth {mean_depth} ({run:?})");
        let bound = Duration::from_micros(tick_us as u64).mul_f64(TRIM_AFTER_INTERVALS + 1.0);
        assert!(run.max_age <= bound, "{run:?}");
        // The surplus is about 0.11 frames a second: a handful of drops a minute, no more.
        assert!(run.evicted + run.skipped <= 10, "{run:?}");
    }

    #[test]
    fn a_60_fps_stream_on_a_120_hz_display_is_not_half_missed() {
        let arrivals = jittered(&every(100_000, 16_666.7, 1_200), 3_000, 7);
        let ticks = every(1_000, 8_333.3, 2_420);
        let run = run(&arrivals, &ticks);
        assert_eq!(run.evicted + run.skipped, 0, "{run:?}");
        assert_eq!(run.presented, arrivals.len() as u64);
        assert!(
            run.idle > 1_000,
            "every other tick is empty by design ({run:?})"
        );
        // A miss is a frame later than its cadence by over half a tick: with ±3 ms of jitter that
        // is rare, not every other tick.
        assert!(
            run.missed * 50 <= run.idle,
            "and those are not misses ({run:?})"
        );
    }

    #[test]
    fn a_30_fps_stream_on_a_60_hz_display_is_not_half_missed() {
        let arrivals = jittered(&every(100_000, 33_333.3, 600), 4_000, 11);
        let ticks = every(2_000, 16_666.7, 1_220);
        let run = run(&arrivals, &ticks);
        assert_eq!(run.evicted + run.skipped, 0, "{run:?}");
        assert_eq!(run.presented, arrivals.len() as u64);
        assert!(run.missed * 50 <= run.idle, "{run:?}");
    }

    #[test]
    fn a_stall_then_a_burst_catches_up_at_once_and_counts_what_it_drops() {
        // 60 fps on 60 Hz, then nothing for 300 ms, then the 18 held frames in 20 ms.
        let mut arrivals = every(100_000, 16_666.7, 120);
        let stalled_at = *arrivals.last().unwrap();
        arrivals.extend(every(stalled_at + 300_000, 1_100.0, 18));
        let resumed = *arrivals.last().unwrap();
        arrivals.extend(every(resumed + 16_667, 16_666.7, 120));
        let ticks = every(8_000, 16_666.7, 300);
        let run = run(&arrivals, &ticks);
        // The stall is a run of misses, as it should be.
        assert!(run.missed >= 15, "{run:?}");
        // The burst cannot all be shown in time: the queue keeps two, the trim the fresher.
        assert!(run.evicted >= 15, "{run:?}");
        // Every frame is accounted for: shown, evicted or skipped.
        assert_eq!(
            run.presented + run.evicted + run.skipped,
            arrivals.len() as u64,
            "{run:?}"
        );
        // And latency recovers: nothing shown waited more than a couple of intervals.
        assert!(run.max_age <= Duration::from_millis(45), "{run:?}");
    }

    #[test]
    fn the_display_interval_follows_a_refresh_change_and_a_stall() {
        let base = Instant::now();
        let at = |us: u64| base + Duration::from_micros(us);
        let mut schedule = PresentSchedule::default();
        schedule.set_paced(true);
        assert_eq!(schedule.display_interval(None), None, "nothing learnt yet");
        for us in every(0, 8_333.3, 20) {
            schedule.tick(at(us));
        }
        let at_120 = schedule.display_interval(None).unwrap();
        assert!(at_120.abs_diff(Duration::from_micros(8_333)) < Duration::from_micros(50));

        // The window moves to a 60 Hz display.
        let moved = 20 * 8_333;
        for us in every(moved, 16_666.7, INTERVAL_WINDOW) {
            schedule.tick(at(us));
        }
        let at_60 = schedule.display_interval(None).unwrap();
        assert!(at_60.abs_diff(Duration::from_micros(16_667)) < Duration::from_micros(50));

        // A stall restarts the learning rather than averaging across it.
        let stalled = moved + 8 * 16_667 + 500_000;
        schedule.tick(at(stalled));
        assert_eq!(schedule.display_interval(None), None);

        // A scanout interval wins when the layer reports one, clamped to a believable rate.
        assert_eq!(
            schedule.display_interval(Some(Duration::from_millis(2))),
            Some(MIN_DISPLAY_INTERVAL)
        );
        assert_eq!(
            schedule.display_interval(Some(Duration::from_millis(500))),
            Some(MAX_DISPLAY_INTERVAL)
        );
    }

    #[test]
    fn a_paced_schedule_with_no_ticks_presents_after_the_watchdog() {
        let base = Instant::now();
        let mut schedule = PresentSchedule::default();
        schedule.set_paced(true);
        schedule.push(frame(base), base);
        match schedule.next(base, None) {
            // Armed but never ticked: present now rather than wait for a link that may not run.
            ScheduleStep::Present { paced: false, .. } => {}
            other => panic!("expected a free-running present, got {other:?}"),
        }

        // Ticks that stop: the frame waits at most the watchdog.
        schedule.tick(base);
        schedule.next(base, None);
        let later = base + Duration::from_millis(10);
        schedule.push(frame(later), later);
        match schedule.next(later, None) {
            ScheduleStep::Wait(Some(wake)) => assert!(wake <= TICK_WATCHDOG),
            other => panic!("expected a bounded wait, got {other:?}"),
        }
        let stopped = base + TICK_WATCHDOG;
        assert!(matches!(
            schedule.next(stopped, None),
            ScheduleStep::Present { paced: false, .. }
        ));
    }

    #[test]
    fn turning_pacing_off_counts_the_frames_it_discards() {
        let base = Instant::now();
        let mut schedule = PresentSchedule::default();
        schedule.set_paced(true);
        schedule.tick(base);
        schedule.push(frame(base), base);
        schedule.push(frame(base), base);
        schedule.set_paced(false);
        assert_eq!(schedule.depth(), 1, "the newest is kept");
        assert_eq!(schedule.take_discarded(), 1);
        assert_eq!(schedule.take_discarded(), 0, "reported once");
    }
}
