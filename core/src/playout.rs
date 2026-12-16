//! Receiver playout (jitter-buffer) policy — the client half of the loss-recovery contract.
//!
//! This is a port of Quasar's browser receiver controller
//! (`quasar/web/src/webrtc/playout.ts`, issues #108 / AS-05 / IL-1) into a pure, engine-neutral
//! state machine. The browser is the release floor for parity, so the thresholds here are the
//! same golden numbers the web client ships (`docs/session-trace/thresholds.json`,
//! `THRESHOLDS_VERSION = 2026-08-23.4`).
//!
//! Why a controller at all: a near-zero receive buffer micro-stutters at presentation in a way
//! `getStats` loss/freeze counters never show, *and* it holds no packet long enough for the
//! sender's negotiated NACK/RTX (`rtx-time=125`) or ULPFEC/RED to land. A fixed large buffer
//! pays for that with permanent input latency. The controller starts at the tier's `playout0`,
//! trims while presentation is smooth, and re-inflates in one step the moment it is not —
//! fast-up, gated-down.
//!
//! The controller is deliberately free of any GStreamer type: it consumes present-interval σ and
//! a freeze delta, and produces a target buffer depth in milliseconds. The engine decides how to
//! apply that target (webrtcbin's `latency` property here; `jitterBufferTarget` in the browser).
//!
//! ## Where the numbers come from
//!
//! Every constant below is a copy of a value in Quasar's golden threshold file, and
//! `thresholds_match_the_golden_file` fails if a copy drifts from it. That mirrors how the web
//! and Go consumers are bound to the same file: the golden file is the spec, the constant is the
//! copy, and a threshold that moves silently is exactly how five vocabularies of "is this
//! healthy" drifted apart in the first place. `fixtures/quasar-thresholds/playout.json` carries
//! the values with their provenance, because `quasar` is not a build dependency of Photon.

use crate::timing::Duration;

/// Default receiver playout target (ms) — the #108 measured smoothness knee.
pub const DEFAULT_PLAYOUT_MS: u32 = 100;
/// Smallest playout the controller descends to (ms) — the T2-measured knee.
pub const PLAYOUT_FLOOR_MS: u32 = 50;
/// Hard ceiling on the buffer (ms).
pub const PLAYOUT_CAP_MS: u32 = 150;
/// Conservative down-step per healthy evaluation window (ms).
const STEP_DOWN_MS: u32 = 10;
/// Multiplier applied to the buffer on a degraded window.
const STEP_UP_FACTOR: f64 = 1.5;
/// Dwell after a step-up before descending again.
const HOLD: Duration = Duration::from_secs(30);
/// IL-1 shortened dwell once the path is confirmed locally healthy.
const HOLD_FAST: Duration = Duration::from_secs(10);
/// IL-1 accelerated down-step (ms).
const STEP_DOWN_FAST_MS: u32 = 15;
/// Present-interval σ (ms) at or below which the controller may trim the buffer.
const HEALTHY_SD_MS: f64 = 12.0;
/// Present-interval σ (ms) at or above which the controller re-inflates.
const DEGRADED_SD_MS: f64 = 18.0;
/// Consecutive healthy evaluations before fast descent is trusted.
const HEALTHY_STREAK_FOR_FAST: u32 = 3;
/// Controller evaluation cadence. Samples arrive at ~1 Hz and are consumed every window.
pub const EVAL_INTERVAL: Duration = Duration::from_secs(5);

/// One ~1 Hz observation of presentation health.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PlayoutHealthSample {
    /// Present-interval σ for the sampling window (ms), or `None` when too few frames were
    /// presented to compute one. A window with no σ and no freeze is not evidence either way.
    pub present_sigma_ms: Option<f64>,
    /// Freeze count observed since the previous sample.
    pub freezes: u32,
}

/// Why the controller moved the target. Carried into the evidence trail so a bake-off run can
/// show *which* signal moved the buffer, not just that it moved.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlayoutChangeReason {
    Freeze,
    Sigma,
}

/// The result of one evaluation window.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PlayoutChange {
    pub from_ms: u32,
    pub to_ms: u32,
    pub reason: PlayoutChangeReason,
}

/// Adaptive receiver playout controller.
///
/// Drive it with [`PlayoutController::sample`] on every stats tick and
/// [`PlayoutController::evaluate`] once per [`EVAL_INTERVAL`]. `evaluate` returns `Some` only
/// when the target actually moved; apply that target to the receive jitter buffer.
///
/// Time is passed in rather than read, so the hold/streak behaviour is testable without sleeping.
#[derive(Debug, Clone)]
pub struct PlayoutController {
    floor_ms: u32,
    current_ms: u32,
    sigma_window: Vec<f64>,
    freezes_in_window: u32,
    /// Elapsed-since-start instant before which no descent is allowed.
    hold_until: Duration,
    /// Monotonic time fed by the caller, as elapsed-since-controller-start.
    now: Duration,
    healthy_streak: u32,
}

impl PlayoutController {
    /// Start at the tier's `playout0`, clamped to the cap. The floor never exceeds the start.
    pub fn new(playout0_ms: u32) -> Self {
        Self::with_floor(playout0_ms, PLAYOUT_FLOOR_MS)
    }

    pub fn with_floor(playout0_ms: u32, floor_ms: u32) -> Self {
        let current_ms = playout0_ms.min(PLAYOUT_CAP_MS);
        Self {
            floor_ms: floor_ms.min(current_ms),
            current_ms,
            sigma_window: Vec::new(),
            freezes_in_window: 0,
            hold_until: Duration::ZERO,
            now: Duration::ZERO,
            healthy_streak: 0,
        }
    }

    /// The target the receive jitter buffer should currently hold, in milliseconds.
    pub fn target_ms(&self) -> u32 {
        self.current_ms
    }

    /// Feed one ~1 Hz health observation. Buffered until the next [`Self::evaluate`].
    pub fn sample(&mut self, sample: PlayoutHealthSample) {
        if let Some(sigma) = sample.present_sigma_ms {
            if sigma.is_finite() {
                self.sigma_window.push(sigma);
            }
        }
        self.freezes_in_window = self.freezes_in_window.saturating_add(sample.freezes);
    }

    /// Consume the buffered window and decide the next target. `elapsed` is monotonic time since
    /// the controller was created; it drives the hold timer only.
    pub fn evaluate(&mut self, elapsed: Duration) -> Option<PlayoutChange> {
        self.now = elapsed;
        let froze = self.freezes_in_window > 0;
        let sigma = median(&mut self.sigma_window);
        self.sigma_window.clear();
        self.freezes_in_window = 0;

        // No frames this window (e.g. the app is occluded and presentation stopped): hold the
        // current target rather than guess from an empty window.
        let sigma = match (sigma, froze) {
            (None, false) => return None,
            (sigma, _) => sigma,
        };

        let degraded = froze || sigma.is_some_and(|sigma| sigma >= DEGRADED_SD_MS);
        let healthy = !froze && sigma.is_some_and(|sigma| sigma <= HEALTHY_SD_MS);

        if degraded {
            // Re-inflate in one step, reset the streak, re-arm the full hold. The fast-up /
            // gated-down asymmetry is what earns the controller its keep under real loss.
            self.healthy_streak = 0;
            self.hold_until = self.now + HOLD;
            let next =
                ((self.current_ms as f64 * STEP_UP_FACTOR).round() as u32).min(PLAYOUT_CAP_MS);
            return self.set(
                next,
                if froze {
                    PlayoutChangeReason::Freeze
                } else {
                    PlayoutChangeReason::Sigma
                },
            );
        }

        if healthy {
            self.healthy_streak = self.healthy_streak.saturating_add(1);
            let fast = self.healthy_streak >= HEALTHY_STREAK_FOR_FAST;
            if fast {
                // Retroactively re-base a hold armed under the conservative regime.
                let shortened = self.hold_until.saturating_sub(HOLD) + HOLD_FAST;
                if shortened < self.hold_until {
                    self.hold_until = shortened;
                }
            }
            let step = if fast {
                STEP_DOWN_FAST_MS
            } else {
                STEP_DOWN_MS
            };
            if self.now >= self.hold_until && self.current_ms > self.floor_ms {
                let next = self.current_ms.saturating_sub(step).max(self.floor_ms);
                return self.set(next, PlayoutChangeReason::Sigma);
            }
            return None;
        }

        // Hysteresis band: no change, and the streak pauses (neither advances nor resets) so a
        // wobbly path never accrues toward fast descent.
        None
    }

    fn set(&mut self, to_ms: u32, reason: PlayoutChangeReason) -> Option<PlayoutChange> {
        if to_ms == self.current_ms {
            return None;
        }
        let from_ms = self.current_ms;
        self.current_ms = to_ms;
        Some(PlayoutChange {
            from_ms,
            to_ms,
            reason,
        })
    }
}

/// True median: an even-length window averages the middle pair rather than leaning low.
fn median(samples: &mut [f64]) -> Option<f64> {
    if samples.is_empty() {
        return None;
    }
    samples.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let mid = samples.len() / 2;
    Some(if samples.len().is_multiple_of(2) {
        (samples[mid - 1] + samples[mid]) / 2.0
    } else {
        samples[mid]
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A window with no samples holds the target, however many windows in a row that happens.
    ///
    /// This is the property #161 leans on. An engine that has no presentation cadence to offer
    /// stops feeding the controller rather than feeding it a decode cadence, and the controller
    /// must then sit still at the tier's `playout0` — not drift, not decay, not descend to the
    /// floor on the argument that nothing bad has happened.
    #[test]
    fn a_controller_with_nothing_to_judge_holds_its_target() {
        let mut controller = PlayoutController::new(DEFAULT_PLAYOUT_MS);
        let mut elapsed = Duration::ZERO;

        for _ in 0..40 {
            elapsed += EVAL_INTERVAL;
            assert_eq!(
                controller.evaluate(elapsed),
                None,
                "an empty window is not evidence either way"
            );
        }

        assert_eq!(controller.target_ms(), DEFAULT_PLAYOUT_MS);
    }

    /// And the decode cadence a headless run would have fed it is exactly what inflates it.
    ///
    /// Kept as the counter-example to the test above: this is not a controller bug, it is the
    /// controller working correctly on an input that means something else. σ ≈ 30 ms is what a
    /// healthy 60 fps decode-arrival series measures, and the controller is right to treat 30 ms
    /// of presentation jitter as degraded — it simply was never presentation jitter.
    #[test]
    fn a_decode_cadence_sigma_pins_the_controller_at_its_cap() {
        let mut controller = PlayoutController::new(DEFAULT_PLAYOUT_MS);
        let mut elapsed = Duration::ZERO;

        for _ in 0..10 {
            controller.sample(PlayoutHealthSample {
                present_sigma_ms: Some(30.0),
                freezes: 0,
            });
            elapsed += EVAL_INTERVAL;
            controller.evaluate(elapsed);
        }

        assert_eq!(
            controller.target_ms(),
            PLAYOUT_CAP_MS,
            "1.5x per degraded window, clamped at the cap"
        );
    }

    /// The controller is a port, so parity with the browser is only real while the two descend
    /// from the same measured knees. Bind every constant to the golden file (review item 10).
    #[test]
    fn thresholds_match_the_golden_file() {
        let golden: serde_json::Value = serde_json::from_str(include_str!(
            "../../fixtures/quasar-thresholds/playout.json"
        ))
        .expect("the pinned threshold fixture parses");
        let value = |key: &str| -> f64 {
            golden["thresholds"][key]["value"]
                .as_f64()
                .unwrap_or_else(|| panic!("{key} is missing from the pinned thresholds"))
        };

        assert_eq!(
            f64::from(DEFAULT_PLAYOUT_MS),
            value("web.playout.default_ms")
        );
        assert_eq!(f64::from(PLAYOUT_FLOOR_MS), value("web.playout.floor_ms"));
        assert_eq!(f64::from(PLAYOUT_CAP_MS), value("web.playout.cap_ms"));
        assert_eq!(f64::from(STEP_DOWN_MS), value("web.playout.step_down_ms"));
        assert_eq!(STEP_UP_FACTOR, value("web.playout.step_up_factor"));
        assert_eq!(HOLD.as_millis() as f64, value("web.playout.hold_ms"));
        assert_eq!(
            HOLD_FAST.as_millis() as f64,
            value("web.playout.hold_fast_ms")
        );
        assert_eq!(
            f64::from(STEP_DOWN_FAST_MS),
            value("web.playout.step_down_fast_ms")
        );
        assert_eq!(HEALTHY_SD_MS, value("web.playout.healthy_sd_ms"));
        assert_eq!(DEGRADED_SD_MS, value("web.playout.degraded_sd_ms"));
        assert_eq!(
            f64::from(HEALTHY_STREAK_FOR_FAST),
            value("web.playout.healthy_streak_for_fast")
        );
        assert_eq!(
            EVAL_INTERVAL.as_millis() as f64,
            value("web.playout.eval_interval_ms")
        );
    }

    fn smooth() -> PlayoutHealthSample {
        PlayoutHealthSample {
            present_sigma_ms: Some(4.0),
            freezes: 0,
        }
    }

    fn rough() -> PlayoutHealthSample {
        PlayoutHealthSample {
            present_sigma_ms: Some(25.0),
            freezes: 0,
        }
    }

    #[test]
    fn starts_at_the_tier_playout0_and_never_exceeds_the_cap() {
        assert_eq!(PlayoutController::new(100).target_ms(), 100);
        assert_eq!(PlayoutController::new(400).target_ms(), PLAYOUT_CAP_MS);
    }

    #[test]
    fn floor_never_exceeds_the_starting_target() {
        let mut controller = PlayoutController::with_floor(20, PLAYOUT_FLOOR_MS);
        controller.sample(smooth());
        assert_eq!(controller.evaluate(EVAL_INTERVAL), None, "already at floor");
        assert_eq!(controller.target_ms(), 20);
    }

    #[test]
    fn a_smooth_path_descends_by_the_conservative_step_toward_the_floor() {
        let mut controller = PlayoutController::new(100);
        let change = {
            controller.sample(smooth());
            controller.evaluate(EVAL_INTERVAL).expect("first descent")
        };
        assert_eq!((change.from_ms, change.to_ms), (100, 90));
        assert_eq!(change.reason, PlayoutChangeReason::Sigma);

        controller.sample(smooth());
        let change = controller.evaluate(EVAL_INTERVAL * 2).expect("second");
        assert_eq!(change.to_ms, 80);
    }

    #[test]
    fn descent_accelerates_after_a_healthy_streak_and_stops_at_the_floor() {
        let mut controller = PlayoutController::new(100);
        let mut elapsed = Duration::ZERO;
        for _ in 0..40 {
            elapsed += EVAL_INTERVAL;
            controller.sample(smooth());
            controller.evaluate(elapsed);
        }
        assert_eq!(controller.target_ms(), PLAYOUT_FLOOR_MS);

        // At the floor a further healthy window is a no-op, not an underflow.
        controller.sample(smooth());
        assert_eq!(controller.evaluate(elapsed + EVAL_INTERVAL), None);
        assert_eq!(controller.target_ms(), PLAYOUT_FLOOR_MS);

        // The third healthy evaluation onward uses the accelerated step.
        let mut fast = PlayoutController::new(150);
        for tick in 1..=3 {
            fast.sample(smooth());
            fast.evaluate(EVAL_INTERVAL * tick);
        }
        assert_eq!(fast.target_ms(), 150 - STEP_DOWN_MS * 2 - STEP_DOWN_FAST_MS);
    }

    #[test]
    fn a_degraded_window_re_inflates_in_one_step_and_arms_the_hold() {
        let mut controller = PlayoutController::new(100);
        controller.sample(smooth());
        controller.evaluate(EVAL_INTERVAL);
        assert_eq!(controller.target_ms(), 90);

        controller.sample(rough());
        let change = controller.evaluate(EVAL_INTERVAL * 2).expect("re-inflate");
        assert_eq!((change.from_ms, change.to_ms), (90, 135));

        // The hold blocks descent while the path is only provisionally healthy.
        for tick in 3..=4 {
            controller.sample(smooth());
            assert_eq!(
                controller.evaluate(EVAL_INTERVAL * tick),
                None,
                "descent must wait out the hold"
            );
        }
        assert_eq!(controller.target_ms(), 135);

        // IL-1: the third consecutive healthy window re-bases the conservative hold to the
        // fast dwell, which has already elapsed here, so descent resumes at the fast step.
        controller.sample(smooth());
        let change = controller
            .evaluate(EVAL_INTERVAL * 5)
            .expect("fast descent");
        assert_eq!(
            (change.from_ms, change.to_ms),
            (135, 135 - STEP_DOWN_FAST_MS)
        );
    }

    #[test]
    fn a_freeze_re_inflates_even_when_sigma_looks_healthy() {
        let mut controller = PlayoutController::new(60);
        controller.sample(PlayoutHealthSample {
            present_sigma_ms: Some(2.0),
            freezes: 1,
        });
        let change = controller
            .evaluate(EVAL_INTERVAL)
            .expect("freeze re-inflates");
        assert_eq!(change.reason, PlayoutChangeReason::Freeze);
        assert_eq!(change.to_ms, 90);
    }

    #[test]
    fn re_inflation_is_bounded_by_the_cap() {
        let mut controller = PlayoutController::new(PLAYOUT_CAP_MS);
        controller.sample(rough());
        assert_eq!(controller.evaluate(EVAL_INTERVAL), None);
        assert_eq!(controller.target_ms(), PLAYOUT_CAP_MS);
    }

    #[test]
    fn the_hysteresis_band_neither_moves_the_target_nor_advances_the_streak() {
        let mut controller = PlayoutController::new(100);
        for tick in 1..=5 {
            controller.sample(PlayoutHealthSample {
                present_sigma_ms: Some(15.0),
                freezes: 0,
            });
            assert_eq!(controller.evaluate(EVAL_INTERVAL * tick), None);
        }
        assert_eq!(controller.target_ms(), 100);

        // The first healthy window after the band uses the conservative step, proving the
        // streak did not accrue during it.
        controller.sample(smooth());
        let change = controller.evaluate(EVAL_INTERVAL * 6).expect("descent");
        assert_eq!(change.to_ms, 100 - STEP_DOWN_MS);
    }

    #[test]
    fn an_empty_window_holds_rather_than_guesses() {
        let mut controller = PlayoutController::new(100);
        assert_eq!(controller.evaluate(EVAL_INTERVAL), None);
        assert_eq!(controller.target_ms(), 100);
    }

    #[test]
    fn median_averages_the_middle_pair_of_an_even_window() {
        assert_eq!(median(&mut [4.0, 1.0, 3.0, 2.0]), Some(2.5));
        assert_eq!(median(&mut [5.0, 1.0, 3.0]), Some(3.0));
        assert_eq!(median(&mut []), None);
    }
}
