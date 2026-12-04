//! Even scrolling from uneven input (owner review 2026-11-26, "smoothness feels the same").
//!
//! Measured with the pilot's `scroll_trace` at this Mac's 165 Hz: a trackpad reports at its own
//! rate (60 to 120 events a second), slower than the panel refreshes, and GPUI draws a frame only
//! when an event moved the page. So the page moved on two refreshes in three (a 120 Hz trackpad)
//! or one in three (60 Hz momentum), by a whole event's step, and stood still in between: a
//! judder of 0.7 to 2.5 (`scroll_trace`'s measure; 0 is even motion), the rigid feel. A mouse
//! wheel's notch jumped 78 pt at once. A browser draws a scroll at the panel's rate from the
//! input's velocity; this does the same for a scroll container.
//!
//! [`ScrollSmoother`] sits between the container's offset as input left it (GPUI's wheel listener
//! adds each event's delta to the offset drawn; a focus move sets it) and the offset drawn. Every
//! frame it moves the drawn offset by the input's velocity (an average over about 30 ms), pulled
//! toward where the input says the page should be (a time constant of about 58 ms, whatever the
//! refresh rate), never past it. While the page is still catching up it asks for the next frame,
//! so every refresh draws one step; once it lands it asks for none. Steady input is followed with
//! no added delay (the drawn offset rides the input's velocity, it does not wait for it); input
//! that stops is met at once (never overshot, nothing springs back); a wheel's notch or a focus
//! move glides over about 40 ms at any rate from 24 to 240 Hz, an ease-out inside `dur-micro`,
//! the first notch after a pause too. Under Reduce Motion the input is drawn as it comes.
//!
//! A wheel turned steadily sends a notch every 30 to 120 ms, slower than any trackpad. Each notch
//! gliding in over 40 ms left the page standing between them (council round 2: wheel judder 1.14
//! to 1.18, coverage 0.90). So input that comes further apart than [`INPUT_GAP`] is averaged and
//! pulled over times that follow its own cadence ([`CADENCE_VELOCITY`], [`CADENCE_PULL`], up to
//! [`MAX_CADENCE`]): one notch's glide runs into the next, and the page moves on every refresh
//! at the wheel's average speed. A trackpad's input (8 to 17 ms apart) and a focus move keep the
//! times above.
//!
//! Pure arithmetic in points (positive: down, or right), on the caller's clock; no GPUI.

/// How fast the velocity estimate follows the input (seconds): long enough to average a 60 Hz
/// device's events, short enough to follow a fling's deceleration.
const VELOCITY_TAU: f64 = 0.030;
/// How fast the drawn offset closes on the input's, on top of the velocity's step (seconds): the
/// share closed over a frame of `dt` is `1 - exp(-dt / PULL_TAU)`, so a glide lasts as long at
/// 24 Hz as at 240 Hz, and through a change of refresh rate (a tenth a frame at 165 Hz).
const PULL_TAU: f64 = 0.0575;
/// Closer than this to the input's offset (points) is there.
const AT_TARGET: f64 = 0.25;
/// A frame further than this from the last one (seconds) comes after a pause: the input had
/// stopped, the velocity is zero, and the frame is stepped as one ordinary frame
/// ([`ScrollSmoother::period`]), so what the input does next glides from where the page is.
const MAX_STEP: f64 = 0.050;
/// The shortest step the velocity is estimated over (seconds): two frames drawn almost together
/// (a draw at once on the heels of the display link's) must not read as a burst of speed.
const MIN_STEP: f64 = 0.004;
/// Below this velocity (points a second) the page has stopped.
const STOPPED: f64 = 1.0;
/// Input this recent (seconds) is still coming: a 60 Hz device's interval, with room for jitter.
/// Once it is older, a page that has landed stops (no velocity, no frame asked for).
const INPUT_GAP: f64 = 0.025;
/// A frame period before any has been measured (seconds): 60 Hz.
const FIRST_PERIOD: f64 = 1.0 / 60.0;
/// The most an offset at `offset` points moves by passing through the container's `f32` and
/// back: two units in its last place (a 25 000 pt library offset rounds by up to 0.002), at
/// least 0.002 pt.
fn rounding(offset: f64) -> f64 {
    (offset.abs() * 2.0 * f64::from(f32::EPSILON)).max(0.002)
}
/// Input further apart than this (seconds) is a new burst: its interval is not a cadence.
const BURST_GAP: f64 = 0.2;
/// The longest cadence the times follow (seconds): a slowly turned wheel still lands within
/// about 0.2 s of its last notch.
const MAX_CADENCE: f64 = 0.1;
/// The velocity's averaging time as a multiple of the input's cadence: about three notches, so a
/// steady wheel reads as one speed rather than a burst a notch.
const CADENCE_VELOCITY: f64 = 3.0;
/// The pull's time constant as a multiple of the cadence: a notch's glide lasts until the next.
const CADENCE_PULL: f64 = 2.0;

/// One scroll container's drawn offset, on one axis.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ScrollSmoother {
    /// What was drawn last (`None` before the first frame, and after [`Self::forget`]).
    shown: Option<f64>,
    /// Where the input says the page should be.
    target: f64,
    /// The target at the last frame, for the velocity.
    last_target: f64,
    /// Points a second.
    velocity: f64,
    /// When the last frame was stepped (seconds).
    stepped_at: f64,
    /// The display's frame period as recent frames measured it (seconds; 0 before any).
    period: f64,
    /// When the input last moved the target (seconds).
    input_at: f64,
    /// How far apart the input's moves come (seconds, a running average; 0 before two within
    /// [`BURST_GAP`] of each other). Only discrete input counts ([`Self::set_discrete`]).
    cadence: f64,
    /// The input is a wheel's notches (line deltas), not a trackpad's pixels.
    discrete: bool,
}

/// What to draw this frame.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Smoothed {
    /// The offset to draw (points).
    pub offset: f64,
    /// The page is still moving on its own: draw the next frame too.
    pub moving: bool,
}

impl ScrollSmoother {
    /// The offset to draw at `now` (seconds), given the container's offset as input left it
    /// (`raw`: the drawn offset plus whatever the wheel added since, or a focus move's own
    /// offset) and how far it can scroll (`max`; 0 when unknown: not clamped). `jumped`: `raw`
    /// was set outright this frame (a focus move), not moved by a delta from the drawn offset.
    /// `reduce_motion`: draw the input as it comes.
    ///
    /// GPUI's wheel listener adds each delta to the offset unclamped and clamps only when the
    /// container is laid out, after this has run (`Interactivity::clamp_scroll_position`, in
    /// prepaint), and it drops a delta only when the drawn offset is already at the edge it
    /// points to; the drawn offset never passes the target, so the target is then at that edge
    /// too. So `raw - drawn` is the whole of the input since the last frame, and the target is
    /// clamped here, once, to the content.
    pub fn step(
        &mut self,
        raw: f64,
        max: f64,
        now: f64,
        jumped: bool,
        reduce_motion: bool,
    ) -> Smoothed {
        let Some(shown) = self.shown.filter(|_| !reduce_motion) else {
            return self.reset(raw, now);
        };
        // The container hands back the offset drawn as an `f32`: a difference that small is the
        // rounding, not input (read as input, it kept a landed page moving on, past the target).
        let delta = raw - shown;
        // A wheel turned back while the page still glides the other way: the rest of that glide
        // is dropped, so the page turns at once from where it is drawn ([`Self::reversed`]).
        let reversed = !jumped && self.reversed(shown, delta);
        let target = if jumped || reversed {
            raw
        } else if delta.abs() <= rounding(shown) {
            self.target
        } else {
            self.target + delta
        };
        if reversed {
            // From rest at the drawn offset: the notch is the input, not the glide dropped.
            self.velocity = 0.0;
            self.cadence = 0.0;
            self.input_at = f64::NEG_INFINITY;
            self.last_target = shown;
        }
        self.target = if max > 0.0 {
            target.clamp(0.0, max)
        } else {
            target.max(0.0)
        };
        let since = now - self.stepped_at;
        let dt = if !(0.0..=MAX_STEP).contains(&since) {
            // After a pause (or a clock that went back): an ordinary frame from rest.
            self.velocity = 0.0;
            self.period()
        } else {
            let dt = since.max(1e-4);
            self.period = if self.period > 0.0 {
                self.period + (dt - self.period) * 0.2
            } else {
                dt
            };
            dt
        };
        let input = self.target - self.last_target;
        self.last_target = self.target;
        if input != 0.0 {
            let apart = now - self.input_at;
            if jumped || !self.discrete || apart >= BURST_GAP {
                // A focus move glides as its own; a trackpad's input (its momentum included) keeps
                // the default times; a pause starts a new burst. None of them is a cadence.
                self.cadence = 0.0;
            } else {
                self.cadence = if self.cadence > 0.0 {
                    self.cadence + (apart - self.cadence) * 0.5
                } else {
                    apart
                };
            }
            self.input_at = now;
        }
        let (velocity_tau, pull_tau, input_gap) = self.times(jumped);
        let coming = now - self.input_at <= input_gap;
        let over = dt.max(MIN_STEP);
        self.velocity += (input / over - self.velocity) * (1.0 - (-over / velocity_tau).exp());
        let mut next = shown + self.velocity * dt;
        next += (self.target - next) * (1.0 - (-dt / pull_tau).exp());
        let crossed = (self.target - shown) * (self.target - next) < 0.0;
        if crossed || (self.target - next).abs() < AT_TARGET || self.target == shown {
            next = self.target;
            // Landed after the input stopped: nothing is left to move, and no frame more is
            // asked for. Input still coming keeps its velocity (its next event follows on).
            if !coming {
                self.velocity = 0.0;
            }
        }
        self.shown = Some(next);
        self.stepped_at = now;
        Smoothed {
            offset: next,
            moving: next != self.target || (coming && self.velocity.abs() > STOPPED),
        }
    }

    /// The container was moved by `by` (raw points) in one jump that is drawn at once (a d-pad
    /// step's reveal): the drawn offset and the glide's target move with it, so only what else
    /// came in the same frame (a wheel notch) glides, and a page at rest stays at rest.
    pub fn shift(&mut self, by: f64) {
        if let Some(shown) = self.shown.as_mut() {
            *shown += by;
            self.target += by;
            self.last_target += by;
        }
    }

    /// The container is another page now, or the same page laid out afresh (the screen changed):
    /// the next frame draws its offset as it is.
    pub fn forget(&mut self) {
        self.shown = None;
    }

    fn reset(&mut self, raw: f64, now: f64) -> Smoothed {
        *self = ScrollSmoother {
            shown: Some(raw),
            target: raw,
            last_target: raw,
            velocity: 0.0,
            stepped_at: now,
            period: self.period,
            input_at: f64::NEG_INFINITY,
            cadence: 0.0,
            discrete: self.discrete,
        };
        Smoothed {
            offset: raw,
            moving: false,
        }
    }

    /// Whether a wheel's input (`delta`, from the drawn offset `shown`) turns back against the
    /// glide still to run (to the target). Kept, that rest of the glide carried the page on the
    /// old way for the notch's first refreshes, and the turn landed a whole cadence late (council
    /// round 3: the wheel's event to drawn up to 154 ms). A trackpad's input follows the fingers
    /// already ([`VELOCITY_TAU`]); its small back-and-forth is not a turn.
    fn reversed(&self, shown: f64, delta: f64) -> bool {
        let left = self.target - shown;
        self.discrete
            && delta.abs() > rounding(shown)
            && left.abs() > AT_TARGET
            && left * delta < 0.0
    }

    /// The velocity's averaging time, the pull's time constant and how long input still counts
    /// as coming (seconds): the defaults, or for input slower than a trackpad (a wheel's notches)
    /// times that follow its cadence.
    fn times(&self, jumped: bool) -> (f64, f64, f64) {
        if jumped || self.cadence <= INPUT_GAP {
            return (VELOCITY_TAU, PULL_TAU, INPUT_GAP);
        }
        let cadence = self.cadence.min(MAX_CADENCE);
        (
            (cadence * CADENCE_VELOCITY).max(VELOCITY_TAU),
            (cadence * CADENCE_PULL).max(PULL_TAU),
            cadence * 1.5,
        )
    }

    /// The frame period to step a frame after a pause with.
    fn period(&self) -> f64 {
        if self.period > 0.0 {
            self.period
        } else {
            FIRST_PERIOD
        }
    }

    /// Whether the input moving the page now is a wheel's notches (line deltas): only those set
    /// a cadence. A trackpad's pixels, momentum included, keep the default times.
    pub fn set_discrete(&mut self, discrete: bool) {
        self.discrete = discrete;
    }

    /// Where the input says the page should be (points).
    pub fn target(&self) -> f64 {
        self.target
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PERIOD: f64 = 1.0 / 165.0;

    /// A d-pad step's jump drawn at once (`shift`): a page at rest lands at once; a wheel notch in
    /// the same frame still glides, from where the jump put the page.
    #[test]
    fn a_shifted_jump_is_drawn_at_once_and_a_notch_with_it_glides() {
        let mut smoother = ScrollSmoother::default();
        smoother.set_discrete(true);
        smoother.step(100.0, 1000.0, 0.0, false, false);
        smoother.shift(50.0);
        let alone = smoother.step(150.0, 1000.0, PERIOD, false, false);
        assert_eq!(
            alone,
            Smoothed {
                offset: 150.0,
                moving: false
            }
        );

        // A 30-point notch (raw 180 before the reveal), then the reveal's 50 (raw 230).
        smoother.shift(50.0);
        let with_notch = smoother.step(230.0, 1000.0, 2.0 * PERIOD, false, false);
        assert!(with_notch.moving, "{with_notch:?}");
        assert!(
            with_notch.offset > 200.0 && with_notch.offset < 230.0,
            "the jump at once, the notch gliding: {with_notch:?}"
        );
        let mut now = 2.0 * PERIOD;
        let mut last = with_notch;
        while last.moving && now < 1.0 {
            now += PERIOD;
            last = smoother.step(230.0, 1000.0, now, false, false);
        }
        assert_eq!(last.offset, 230.0, "and lands");
    }

    /// Judder as `scroll_trace` measures it: each frame's step against a five-frame average,
    /// as a share of the mean step.
    fn judder(steps: &[f64]) -> f64 {
        let mean = steps.iter().map(|s| s.abs()).sum::<f64>() / steps.len() as f64;
        let mut squares = 0.0;
        for i in 2..steps.len() - 2 {
            let local = steps[i - 2..=i + 2].iter().sum::<f64>() / 5.0;
            squares += (steps[i] - local).powi(2);
        }
        (squares / (steps.len() - 4) as f64).sqrt() / mean
    }

    /// A scroll at `speed` points a second from a device reporting at `hz`, each event landing
    /// at the next refresh (as AppKit and GPUI deliver it): the drawn offset at every refresh,
    /// with and without the smoother, and the input's own offset.
    fn run(hz: f64, speed: f64, seconds: f64, smooth: bool) -> (Vec<f64>, Vec<f64>) {
        let mut smoother = ScrollSmoother::default();
        let mut drawn = 0.0;
        let (mut shown, mut input) = (Vec::new(), Vec::new());
        let mut sent = 0usize;
        let mut total = 0.0;
        // The input stops at `seconds`; the frames run on 0.2 s after.
        for frame in 0..((seconds + 0.2) / PERIOD) as usize {
            let now = frame as f64 * PERIOD;
            let mut raw = drawn;
            while (sent as f64) / hz <= now && (sent as f64) / hz < seconds {
                raw += speed / hz;
                total += speed / hz;
                sent += 1;
            }
            drawn = if smooth {
                smoother.step(raw, 0.0, now, false, false).offset
            } else {
                raw
            };
            shown.push(drawn);
            input.push(total);
        }
        (shown, input)
    }

    fn steps(offsets: &[f64]) -> Vec<f64> {
        offsets.windows(2).map(|pair| pair[1] - pair[0]).collect()
    }

    #[test]
    fn a_slow_device_drawn_at_the_panel_rate_moves_every_refresh() {
        for hz in [60.0, 90.0, 120.0] {
            let (raw, _) = run(hz, 1500.0, 1.0, false);
            let (smooth, _) = run(hz, 1500.0, 1.0, true);
            let raw_judder = judder(&steps(&raw)[20..150]);
            let smooth_judder = judder(&steps(&smooth)[20..150]);
            assert!(
                smooth_judder < raw_judder / 3.0,
                "{hz} Hz: judder {raw_judder:.2} unsmoothed, {smooth_judder:.2} smoothed"
            );
            let still = steps(&smooth)[20..150]
                .iter()
                .filter(|s| **s == 0.0)
                .count();
            assert_eq!(still, 0, "{hz} Hz: refreshes that did not move");
        }
    }

    #[test]
    fn steady_input_is_followed_without_delay_and_never_overshot() {
        let (smooth, input) = run(120.0, 1500.0, 0.6, true);
        // Mid-scroll the drawn page is within one event's step of the input.
        for frame in 40..90 {
            assert!(
                (input[frame] - smooth[frame]).abs() <= 1500.0 / 120.0 + 0.5,
                "frame {frame}: {} drawn, {} input",
                smooth[frame],
                input[frame]
            );
        }
        // After the input stops it lands on the input's offset and never goes past it.
        let end = *input.last().unwrap();
        assert!(smooth.iter().all(|offset| *offset <= end + 1e-9));
        assert_eq!(*smooth.last().unwrap(), end);
    }

    /// A wheel notch of `notch` points (GPUI adds it to the drawn offset) at `hz`, after `warm`
    /// frames at that rate and a pause of `pause` seconds; the frames after it, for 0.4 s, with
    /// their times from the notch.
    fn notch(hz: f64, pause: f64, notch: f64, max: f64) -> Vec<(f64, Smoothed)> {
        let period = 1.0 / hz;
        let mut smoother = ScrollSmoother::default();
        let mut drawn = 0.0;
        for frame in 0..30 {
            drawn = smoother
                .step(drawn, max, frame as f64 * period, false, false)
                .offset;
        }
        let at = 29.0 * period + pause;
        drawn += notch;
        let mut frames = Vec::new();
        for frame in 0..(0.4 / period) as usize {
            let t = frame as f64 * period;
            let step = smoother.step(drawn, max, at + t, false, false);
            drawn = step.offset;
            frames.push((t, step));
        }
        frames
    }

    #[test]
    fn a_wheel_notch_glides_in_inside_dur_micro_at_any_refresh_rate() {
        for hz in [24.0, 60.0, 120.0, 165.0, 240.0] {
            let frames = notch(hz, 1.0 / hz, 78.0, 0.0);
            let landed = frames
                .iter()
                .find(|(_, step)| step.offset == 78.0)
                .map(|(t, _)| *t)
                .unwrap();
            assert!(landed <= 0.150, "{hz} Hz: landed after {landed} s");
            assert!(
                frames.windows(2).all(|p| p[1].1.offset >= p[0].1.offset),
                "{hz} Hz: went back"
            );
            assert!(frames.iter().all(|(_, step)| step.offset <= 78.0));
            // Not drawn all at once, except where a frame is longer than the glide itself.
            if hz >= 60.0 {
                assert!(frames[0].1.offset < 60.0, "{hz} Hz: {:?}", frames[0]);
            }
        }
    }

    #[test]
    fn the_first_notch_after_a_pause_glides_too() {
        // A second of nothing, then a notch: the owner's mouse wheel.
        for hz in [60.0, 165.0] {
            let frames = notch(hz, 1.0, 78.0, 0.0);
            assert!(
                frames[0].1.offset > 0.0 && frames[0].1.offset < 60.0,
                "{hz} Hz: {:?}",
                frames[0]
            );
            assert!(frames[0].1.moving);
            assert!(frames.iter().any(|(_, step)| step.offset == 78.0));
        }
    }

    #[test]
    fn a_stall_in_the_middle_of_a_glide_keeps_the_rest_of_the_way() {
        let mut smoother = ScrollSmoother::default();
        smoother.step(0.0, 0.0, 0.0, false, false);
        let first = smoother.step(300.0, 0.0, PERIOD, true, false);
        assert!(first.offset < 300.0);
        // The main thread stalls for 400 ms; the page goes on from where it was drawn.
        let mut at = PERIOD + 0.4;
        let mut drawn = smoother.step(first.offset, 0.0, at, false, false);
        assert!(
            drawn.offset > first.offset && drawn.offset < 300.0,
            "{drawn:?}"
        );
        while drawn.moving {
            at += PERIOD;
            drawn = smoother.step(drawn.offset, 0.0, at, false, false);
        }
        assert_eq!(drawn.offset, 300.0);
    }

    #[test]
    fn at_rest_no_frame_is_asked_for() {
        let frames = notch(165.0, PERIOD, 78.0, 0.0);
        let landed = frames.iter().position(|(_, s)| s.offset == 78.0).unwrap();
        // The frame that lands asks for no more, and nothing moves after it.
        assert!(
            frames[landed..].iter().all(|(_, s)| !s.moving),
            "{frames:?}"
        );
        // A page nobody touches never asks for one.
        let mut smoother = ScrollSmoother::default();
        for frame in 0..20 {
            assert!(
                !smoother
                    .step(500.0, 1000.0, frame as f64 * PERIOD, false, false)
                    .moving
            );
        }
    }

    #[test]
    fn a_wheel_into_the_edge_then_back_moves_the_whole_reversal() {
        // At the bottom (1000): a notch down is unclamped in GPUI until layout; the target
        // stays at the edge.
        let mut smoother = ScrollSmoother::default();
        smoother.step(1000.0, 1000.0, 0.0, false, false);
        let step = smoother.step(1078.0, 1000.0, PERIOD, false, false);
        assert_eq!((step.offset, step.moving), (1000.0, false));
        assert_eq!(smoother.target(), 1000.0);
        // A notch back up moves the page the whole notch, gliding.
        let mut drawn = smoother.step(1000.0 - 78.0, 1000.0, 2.0 * PERIOD, false, false);
        assert!(drawn.offset < 1000.0 && drawn.offset > 922.0);
        let mut at = 2.0 * PERIOD;
        while drawn.moving {
            at += PERIOD;
            drawn = smoother.step(drawn.offset, 1000.0, at, false, false);
        }
        assert_eq!(drawn.offset, 922.0);
        // A reversal mid-glide, near the top: down 78 then, two frames in, up 78.
        let mut smoother = ScrollSmoother::default();
        smoother.step(10.0, 1000.0, 0.0, false, false);
        let a = smoother.step(88.0, 1000.0, PERIOD, false, false);
        let b = smoother.step(a.offset - 78.0, 1000.0, 2.0 * PERIOD, false, false);
        assert_eq!(smoother.target(), 10.0);
        assert!(b.offset >= 10.0);
    }

    #[test]
    fn momentum_into_an_edge_lands_on_it_and_stops() {
        // A fling at 3000 pt/s from 120 Hz events toward a bottom 400 pt away.
        let mut smoother = ScrollSmoother::default();
        let mut drawn = smoother.step(0.0, 400.0, 0.0, false, false).offset;
        let mut sent = 0;
        let mut last = None;
        for frame in 1..200 {
            let now = frame as f64 * PERIOD;
            let mut raw = drawn;
            while (sent as f64) / 120.0 <= now && sent < 60 {
                raw += 25.0;
                sent += 1;
            }
            let step = smoother.step(raw, 400.0, now, false, false);
            assert!(step.offset <= 400.0, "past the edge: {step:?}");
            drawn = step.offset;
            last = Some(step);
        }
        assert_eq!(last.map(|s| (s.offset, s.moving)), Some((400.0, false)));
    }

    #[test]
    fn a_focus_move_during_a_glide_aims_at_its_own_offset() {
        let mut smoother = ScrollSmoother::default();
        smoother.step(100.0, 1000.0, 0.0, false, false);
        let step = smoother.step(400.0, 1000.0, PERIOD, true, false);
        assert!(step.moving && step.offset > 100.0 && step.offset < 400.0);
        assert_eq!(smoother.target(), 400.0);
        // A second move while the first glides aims at its own offset, not past it.
        let mut drawn = smoother.step(300.0, 1000.0, 2.0 * PERIOD, true, false);
        assert_eq!(smoother.target(), 300.0);
        let mut at = 2.0 * PERIOD;
        while drawn.moving {
            assert!(drawn.offset <= 300.0 + 1e-9);
            at += PERIOD;
            drawn = smoother.step(drawn.offset, 1000.0, at, false, false);
        }
        assert_eq!(drawn.offset, 300.0);
    }

    #[test]
    fn reduce_motion_draws_input_as_it_comes_and_forget_starts_afresh() {
        let mut still = ScrollSmoother::default();
        still.step(100.0, 1000.0, 0.0, false, true);
        assert_eq!(still.step(400.0, 1000.0, PERIOD, true, true).offset, 400.0);
        let mut smoother = ScrollSmoother::default();
        smoother.step(990.0, 1000.0, 0.0, false, false);
        smoother.step(1090.0, 1000.0, PERIOD, false, false);
        assert_eq!(smoother.target(), 1000.0);
        // Another page (the caller forgets): its offset is drawn as it is.
        smoother.forget();
        let step = smoother.step(0.0, 1000.0, 1.0, false, false);
        assert_eq!((step.offset, step.moving), (0.0, false));
    }

    /// A wheel turned steadily: `notches` notches of `notch` points every `every` seconds, drawn
    /// at `hz`; each refresh's step from the first notch until the page lands.
    fn wheel(hz: f64, notches: usize, every: f64, notch: f64) -> Vec<f64> {
        let period = 1.0 / hz;
        let mut smoother = ScrollSmoother::default();
        smoother.set_discrete(true);
        smoother.step(0.0, 0.0, -period, false, false);
        let (mut drawn, mut sent, mut offsets) = (0.0, 0, vec![0.0]);
        for frame in 0..(3.0 / period) as usize {
            let now = frame as f64 * period;
            let mut raw = drawn;
            while sent < notches && sent as f64 * every <= now + 1e-9 {
                raw += notch;
                sent += 1;
            }
            let step = smoother.step(raw, 0.0, now, false, false);
            // The container holds the offset as an `f32`.
            drawn = f64::from(step.offset as f32);
            offsets.push(drawn);
            if sent == notches && !step.moving {
                break;
            }
        }
        assert!(
            (drawn - notches as f64 * notch).abs() < 1e-3,
            "the page lands on the input"
        );
        steps(&offsets)
    }

    #[test]
    fn a_wheel_turned_steadily_moves_every_refresh_at_its_average_speed() {
        // `scroll_trace`'s wheel: 3-line notches (about 74 pt) 30, 60 and 120 ms apart.
        for hz in [60.0, 120.0, 165.0] {
            for every in [0.030, 0.060, 0.120] {
                let moved = wheel(hz, 12, every, 74.0);
                let judder = judder(&moved);
                // Before (each notch a 40 ms glide): 0.85 at 60 Hz with 60 ms notches, 1.2 with
                // 120 ms; now 0.22 to 0.37.
                assert!(
                    judder < 0.45,
                    "{hz} Hz, every {every} s: judder {judder:.2}"
                );
                let still = moved.iter().filter(|step| step.abs() < 1e-3).count();
                // Before: 0.17 of them at 60 ms, 0.57 at 120 ms (a page landing between notches).
                let most = if every > 0.1 { 0.2 } else { 0.12 };
                assert!(
                    still as f64 <= most * moved.len() as f64,
                    "{hz} Hz, every {every} s: {still} of {} refreshes still",
                    moved.len()
                );
                let back = moved.iter().copied().fold(0.0, f64::min);
                assert!(back >= -1e-3, "{hz} Hz, every {every} s: back {back}");
            }
        }
    }

    #[test]
    fn a_wheel_cadence_leaves_trackpads_and_focus_moves_as_they_were() {
        let mut smoother = ScrollSmoother::default();
        smoother.set_discrete(true);
        // A wheel's cadence (a notch every 60 ms, a frame every 15), then a focus move: the move
        // glides with the default times.
        let mut drawn = smoother.step(0.0, 0.0, 0.0, false, false).offset;
        for frame in 1..=16 {
            let notch = if frame % 4 == 0 { 74.0 } else { 0.0 };
            drawn = smoother
                .step(drawn + notch, 0.0, frame as f64 * 0.015, false, false)
                .offset;
        }
        assert!(smoother.cadence > INPUT_GAP, "cadence {}", smoother.cadence);
        smoother.step(600.0, 0.0, 0.255, true, false);
        assert_eq!(smoother.cadence, 0.0);
        assert_eq!(smoother.times(false), (VELOCITY_TAU, PULL_TAU, INPUT_GAP));
        // A trackpad's events keep the default times, even 60 ms apart (a momentum tail).
        let mut pad = ScrollSmoother::default();
        let mut drawn = pad.step(0.0, 0.0, 0.0, false, false).offset;
        for frame in 1..=16 {
            let delta = if frame % 4 == 0 { 30.0 } else { 0.0 };
            drawn = pad
                .step(drawn + delta, 0.0, frame as f64 * 0.015, false, false)
                .offset;
        }
        assert_eq!(pad.cadence, 0.0);
        assert_eq!(pad.times(false), (VELOCITY_TAU, PULL_TAU, INPUT_GAP));
        // A pause past a burst's gap starts afresh: the first notch after it glides as one.
        let mut wheel = ScrollSmoother::default();
        wheel.set_discrete(true);
        let mut drawn = wheel.step(0.0, 0.0, 0.0, false, false).offset;
        for frame in 1..=16 {
            let notch = if frame % 4 == 0 { 74.0 } else { 0.0 };
            drawn = wheel
                .step(drawn + notch, 0.0, frame as f64 * 0.015, false, false)
                .offset;
        }
        assert!(wheel.cadence > INPUT_GAP);
        let mut at = 16.0 * 0.015;
        while wheel.step(drawn, 0.0, at, false, false).moving {
            at += 0.015;
            drawn = wheel.step(drawn, 0.0, at, false, false).offset;
        }
        wheel.step(drawn + 74.0, 0.0, at + BURST_GAP + 0.1, false, false);
        assert_eq!(wheel.cadence, 0.0);
    }

    #[test]
    fn a_wheel_turned_back_drops_the_rest_of_its_glide() {
        let period = 1.0 / 60.0;
        let mut smoother = ScrollSmoother::default();
        smoother.set_discrete(true);
        let mut drawn = smoother.step(0.0, 10_000.0, 0.0, false, false).offset;
        // Notches down every 60 ms: the page glides on behind them.
        let mut frame = 0;
        for _notch in 0..4 {
            for step in 0..4 {
                frame += 1;
                let raw = drawn + if step == 0 { 74.0 } else { 0.0 };
                drawn = f64::from(
                    smoother
                        .step(raw, 10_000.0, frame as f64 * period * 0.9, false, false)
                        .offset as f32,
                );
            }
        }
        let left = smoother.target() - drawn;
        assert!(left > 20.0, "the page still has {left} pt to glide down");
        // A notch up: the next frame already moves up, and the page lands one notch above
        // where it was drawn, not one notch above where the glide was going.
        let turned_at = drawn;
        frame += 1;
        let step = smoother.step(
            drawn - 74.0,
            10_000.0,
            frame as f64 * period * 0.9,
            false,
            false,
        );
        assert!(
            step.offset < turned_at,
            "{} then {}",
            turned_at,
            step.offset
        );
        assert!((smoother.target() - (turned_at - 74.0)).abs() < 1e-6);
        let mut drawn = f64::from(step.offset as f32);
        let mut moving = step.moving;
        while moving {
            frame += 1;
            let step = smoother.step(drawn, 10_000.0, frame as f64 * period * 0.9, false, false);
            let next = f64::from(step.offset as f32);
            assert!(next <= drawn + 1e-3, "back down to {next} from {drawn}");
            drawn = next;
            moving = step.moving;
            assert!(frame < 200, "the page lands");
        }
        assert!(
            (drawn - (turned_at - 74.0)).abs() < 1e-3,
            "landed at {drawn}"
        );
        // A trackpad's input is not turned this way: it follows the fingers already.
        let mut pad = ScrollSmoother::default();
        let mut drawn = pad.step(0.0, 10_000.0, 0.0, false, false).offset;
        drawn = pad
            .step(drawn + 200.0, 10_000.0, period, false, false)
            .offset;
        let target = pad.target();
        pad.step(drawn - 10.0, 10_000.0, 2.0 * period, false, false);
        assert!((pad.target() - (target - 10.0)).abs() < 1e-6);
    }

    #[test]
    fn rounding_follows_the_offset() {
        assert_eq!(rounding(0.0), 0.002);
        let far = 24_811.0_f64;
        assert!((f64::from(far as f32 + 0.25) - (far + 0.25)).abs() <= rounding(far));
        assert!(rounding(far) < 0.01);
    }

    #[test]
    fn frames_drawn_almost_together_read_no_burst_of_speed() {
        let mut smoother = ScrollSmoother::default();
        smoother.step(0.0, 0.0, 0.0, false, false);
        smoother.step(0.0, 0.0, PERIOD, false, false);
        // A 10 pt delta between frames 0.1 ms apart.
        let step = smoother.step(10.0, 0.0, PERIOD + 1e-4, false, false);
        assert!(step.offset <= 10.0);
        assert!(
            smoother.velocity <= 10.0 / VELOCITY_TAU,
            "velocity {}",
            smoother.velocity
        );
    }
}
