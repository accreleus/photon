//! Client-to-host clock offset from the input channel's ping/pong, and the policy for posting it
//! to `POST /v1/sessions/{id}/trace/clock` (ACC-45 / P06-019).
//!
//! The estimate is the **min-RTT** one the protocol names ("the same min-RTT estimate",
//! `control-api.md` amendment 63): of the recent ping/pong exchanges, the one with the shortest
//! round trip is the one whose midpoint assumption (the host stamped `ts` halfway through the
//! round trip) is least wrong, and half its round trip bounds the error. `client_offset_ms` is
//! the **host's** wall clock minus the client's (`trace-format.md` section 4:
//! `client_offset_ms = host_clock - client_clock`, so `host_ts = client_ts + client_offset_ms`;
//! the server adds it to a client timestamp to get host time). The name is the client's offset,
//! the correction its clock needs. `schema.md` states the opposite sign in one place; the web
//! client's `onPong` (`hostTs - (sendTc + now) / 2`) and the server's use settle it.
//!
//! Absence is meaningful: a client with no estimate posts nothing, never an offset of `0`.

use std::collections::VecDeque;

/// Recent exchanges the min-RTT choice is made over. At the engine's 1 Hz ping this is eight
/// seconds, long enough to contain one uncongested exchange, short enough to follow drift.
pub const OFFSET_WINDOW: usize = 8;
/// Post at least this often once an estimate exists.
pub const CLOCK_POST_INTERVAL_MS: u64 = 60_000;
/// Post early when the estimate has moved by more than this since the last post.
pub const CLOCK_POST_CHANGE_MS: f64 = 5.0;

/// One posted-or-postable estimate.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ClockEstimate {
    /// Host wall clock minus client wall clock, milliseconds.
    pub offset_ms: f64,
    /// Half the round trip of the exchange the offset came from, milliseconds.
    pub uncertainty_ms: f64,
}

/// The offset one exchange implies, host minus client: the host is taken to have stamped
/// `host_ts_ms` at the midpoint of the round trip, which is `send_wall_ms + rtt_ms / 2` on the
/// client's wall clock.
///
/// (`input.md` calls the pong's `ts` host-monotonic; the web client and the shipped agent treat
/// it as epoch milliseconds, which is the only reading under which this is meaningful.)
///
/// `None` for anything non-finite or a negative round trip, so a bad pong cannot become an
/// estimate.
pub fn offset_from_exchange(send_wall_ms: f64, rtt_ms: f64, host_ts_ms: f64) -> Option<f64> {
    let offset = host_ts_ms - (send_wall_ms + rtt_ms / 2.0);
    (send_wall_ms.is_finite() && rtt_ms.is_finite() && rtt_ms >= 0.0 && host_ts_ms.is_finite())
        .then_some(offset)
}

/// A sliding window of `(rtt, offset)` exchanges yielding the min-RTT estimate.
#[derive(Debug, Clone, Default)]
pub struct ClockOffsetWindow {
    samples: VecDeque<(f64, f64)>,
    /// Wall clock minus monotonic clock at the newest exchange, ms. It is constant while the
    /// wall clock is undisturbed; a jump is a clock step (NTP, a manual change, sleep).
    last_wall_minus_mono_ms: Option<f64>,
}

/// A change in wall-minus-monotonic larger than this is a clock step, after which every earlier
/// exchange describes a clock that no longer exists.
pub const CLOCK_STEP_MS: f64 = 50.0;

impl ClockOffsetWindow {
    pub fn new() -> Self {
        Self::default()
    }

    /// As [`Self::record`], also given the client wall clock minus its monotonic clock at the
    /// exchange. If that moved by more than [`CLOCK_STEP_MS`] since the last one the wall clock
    /// was stepped, and the window is flushed before this exchange is added.
    pub fn record_stamped(&mut self, rtt_ms: f64, offset_ms: f64, wall_minus_mono_ms: f64) {
        if !wall_minus_mono_ms.is_finite() {
            return;
        }
        if let Some(last) = self.last_wall_minus_mono_ms {
            if (wall_minus_mono_ms - last).abs() > CLOCK_STEP_MS {
                self.samples.clear();
            }
        }
        self.last_wall_minus_mono_ms = Some(wall_minus_mono_ms);
        self.record(rtt_ms, offset_ms);
    }

    /// Fold one exchange in. Non-finite or negative-RTT exchanges are ignored.
    pub fn record(&mut self, rtt_ms: f64, offset_ms: f64) {
        if !(rtt_ms.is_finite() && rtt_ms >= 0.0 && offset_ms.is_finite()) {
            return;
        }
        if self.samples.len() >= OFFSET_WINDOW {
            self.samples.pop_front();
        }
        self.samples.push_back((rtt_ms, offset_ms));
    }

    /// The estimate from the shortest round trip in the window; `None` while it is empty. Ties go
    /// to the newest exchange.
    pub fn estimate(&self) -> Option<ClockEstimate> {
        self.samples
            .iter()
            .rev()
            .min_by(|a, b| a.0.total_cmp(&b.0))
            .map(|&(rtt, offset)| ClockEstimate {
                offset_ms: offset,
                uncertainty_ms: rtt / 2.0,
            })
    }
}

/// Spacing between posts triggered by a >5 ms change, so a jittery estimate cannot post every
/// second. The 60 s interval is unaffected.
pub const CLOCK_CHANGE_MIN_SPACING_MS: u64 = 5_000;
/// How soon a failed post may be retried when the server gave no hint.
pub const CLOCK_RETRY_FLOOR_MS: u64 = 5_000;

/// When to post: on the first estimate, every [`CLOCK_POST_INTERVAL_MS`], or when the offset has
/// moved more than [`CLOCK_POST_CHANGE_MS`] from the last posted one (at most once per
/// [`CLOCK_CHANGE_MIN_SPACING_MS`]). A failure is retried after a floor, longer when the server
/// said how long to wait (a 429's `Retry-After`).
#[derive(Debug, Clone, Default)]
pub struct ClockPostGate {
    /// Time and offset of the last post the server accepted.
    last: Option<(u64, f64)>,
    /// Time of the last attempt, accepted or not.
    last_attempt_at: Option<u64>,
    /// No attempt before this.
    retry_at: u64,
}

impl ClockPostGate {
    pub fn new() -> Self {
        Self::default()
    }

    /// Whether `estimate` should be posted at `now_ms` (any monotonic millisecond clock).
    pub fn due(&self, now_ms: u64, estimate: &ClockEstimate) -> bool {
        if now_ms < self.retry_at {
            return false;
        }
        match self.last {
            None => true,
            Some((at, offset)) => {
                if now_ms.saturating_sub(at) >= CLOCK_POST_INTERVAL_MS {
                    return true;
                }
                let spaced = self.last_attempt_at.is_none_or(|attempt| {
                    now_ms.saturating_sub(attempt) >= CLOCK_CHANGE_MIN_SPACING_MS
                });
                spaced && (estimate.offset_ms - offset).abs() > CLOCK_POST_CHANGE_MS
            }
        }
    }

    /// Record a post the server accepted.
    pub fn posted(&mut self, now_ms: u64, estimate: &ClockEstimate) {
        self.last = Some((now_ms, estimate.offset_ms));
        self.last_attempt_at = Some(now_ms);
        self.retry_at = 0;
    }

    /// Record a failed attempt: not due again until the floor, or `retry_after_ms` if longer.
    pub fn failed(&mut self, now_ms: u64, retry_after_ms: Option<u64>) {
        self.last_attempt_at = Some(now_ms);
        let wait = retry_after_ms.map_or(CLOCK_RETRY_FLOOR_MS, |ms| ms.max(CLOCK_RETRY_FLOOR_MS));
        self.retry_at = now_ms.saturating_add(wait);
    }

    /// Forget everything; a new session starts afresh.
    pub fn reset(&mut self) {
        *self = Self::default();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn est(offset_ms: f64) -> ClockEstimate {
        ClockEstimate {
            offset_ms,
            uncertainty_ms: 1.0,
        }
    }

    #[test]
    fn exchange_offset_assumes_host_stamped_at_the_midpoint() {
        // Sent at 1000 (client wall), 20 ms round trip, so the midpoint is 1010 on the client's
        // clock; the host stamped 1007 then. Host minus client is -3: add -3 to a client
        // timestamp to get host time (trace-format.md section 4).
        assert_eq!(offset_from_exchange(1000.0, 20.0, 1007.0), Some(-3.0));
        assert_eq!(offset_from_exchange(1000.0, -1.0, 1007.0), None);
        assert_eq!(offset_from_exchange(f64::NAN, 20.0, 1007.0), None);
        assert_eq!(offset_from_exchange(1000.0, 20.0, f64::INFINITY), None);
    }

    #[test]
    fn the_offset_maps_a_client_timestamp_onto_the_host_clock() {
        // Independently constructed: a host whose clock runs 250 ms ahead of the client's, with a
        // symmetric 40 ms round trip. Client sends at client time 5_000, the host stamps at host
        // time (5_000 + 20) + 250, the pong lands at client time 5_040.
        let skew_host_ahead_ms = 250.0;
        let host_ts = (5_000.0 + 20.0) + skew_host_ahead_ms;
        let offset = offset_from_exchange(5_000.0, 40.0, host_ts).unwrap();
        assert_eq!(
            offset, skew_host_ahead_ms,
            "host ahead is a positive offset"
        );
        // And the server's use of it: host_ts = client_ts + client_offset_ms.
        let client_ts = 9_000.0;
        assert_eq!(client_ts + offset, client_ts + skew_host_ahead_ms);
    }

    #[test]
    fn a_wall_clock_step_flushes_the_window() {
        let mut window = ClockOffsetWindow::new();
        window.record_stamped(2.0, 10.0, 1_000.0);
        window.record_stamped(8.0, 10.5, 1_001.0);
        assert_eq!(window.estimate().unwrap().offset_ms, 10.0);
        // The wall clock was stepped by 2 s: the old best exchange describes a clock that is gone.
        window.record_stamped(9.0, 2_010.0, 3_000.0);
        let estimate = window.estimate().unwrap();
        assert_eq!(estimate.offset_ms, 2_010.0);
    }

    #[test]
    fn empty_window_has_no_estimate_never_zero() {
        assert_eq!(ClockOffsetWindow::new().estimate(), None);
    }

    #[test]
    fn estimate_comes_from_the_shortest_round_trip() {
        let mut window = ClockOffsetWindow::new();
        window.record(40.0, 9.0);
        window.record(12.0, -3.2);
        window.record(25.0, 4.0);
        assert_eq!(
            window.estimate(),
            Some(ClockEstimate {
                offset_ms: -3.2,
                uncertainty_ms: 6.0
            })
        );
    }

    #[test]
    fn window_forgets_exchanges_older_than_its_length() {
        let mut window = ClockOffsetWindow::new();
        window.record(1.0, 100.0); // the best, but it will age out
        for _ in 0..OFFSET_WINDOW {
            window.record(10.0, 5.0);
        }
        assert_eq!(window.estimate().unwrap().offset_ms, 5.0);
    }

    #[test]
    fn bad_exchanges_are_ignored() {
        let mut window = ClockOffsetWindow::new();
        window.record(f64::NAN, 1.0);
        window.record(-5.0, 1.0);
        window.record(5.0, f64::NAN);
        assert_eq!(window.estimate(), None);
    }

    #[test]
    fn gate_posts_first_estimate_then_waits_for_interval_or_change() {
        let mut gate = ClockPostGate::new();
        assert!(gate.due(0, &est(1.0)));
        gate.posted(0, &est(1.0));
        assert!(!gate.due(1_000, &est(1.0)));
        assert!(!gate.due(59_999, &est(1.0)));
        assert!(gate.due(60_000, &est(1.0)));
    }

    #[test]
    fn gate_posts_early_only_above_five_ms() {
        let mut gate = ClockPostGate::new();
        gate.posted(0, &est(10.0));
        assert!(
            !gate.due(5_000, &est(15.0)),
            "exactly 5 ms is not above 5 ms"
        );
        assert!(gate.due(5_000, &est(15.1)));
        assert!(gate.due(5_000, &est(4.9)));
    }

    #[test]
    fn a_change_trigger_is_spaced_but_the_minute_is_not() {
        let mut gate = ClockPostGate::new();
        gate.posted(0, &est(0.0));
        gate.posted(1_000, &est(10.0));
        // A further >5 ms move one second later is held back by the spacing...
        assert!(!gate.due(2_000, &est(20.0)));
        // ...and released once the spacing has passed.
        assert!(gate.due(6_000, &est(20.0)));
    }

    #[test]
    fn a_failed_post_is_retried_after_the_floor_not_every_second() {
        let mut gate = ClockPostGate::new();
        assert!(gate.due(0, &est(1.0)));
        gate.failed(0, None);
        assert!(!gate.due(1_000, &est(1.0)));
        assert!(!gate.due(CLOCK_RETRY_FLOOR_MS - 1, &est(1.0)));
        assert!(
            gate.due(CLOCK_RETRY_FLOOR_MS, &est(1.0)),
            "still no accepted post"
        );
    }

    #[test]
    fn a_rate_limit_hint_longer_than_the_floor_is_honoured() {
        let mut gate = ClockPostGate::new();
        gate.failed(0, Some(30_000));
        assert!(!gate.due(29_999, &est(1.0)));
        assert!(gate.due(30_000, &est(1.0)));
        // A hint shorter than the floor does not shorten it.
        gate.failed(40_000, Some(1_000));
        assert!(!gate.due(40_000 + CLOCK_RETRY_FLOOR_MS - 1, &est(1.0)));
    }

    #[test]
    fn reset_forgets() {
        let mut gate = ClockPostGate::new();
        gate.posted(6, &est(1.0));
        gate.failed(7, Some(60_000));
        gate.reset();
        assert!(gate.due(8, &est(1.0)));
    }
}
