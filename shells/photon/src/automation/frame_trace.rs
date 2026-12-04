//! The `frame_trace` report: frame pacing over a scripted scroll or hover (owner review
//! 2026-11-25, "while moving around the screen it feels very low frame rate"; spec §6: scrolling
//! a 500-title library, no frame over 2 × the refresh interval). Pure arithmetic over the
//! timestamps the view records; the view (`app.rs`) drives the script.

use serde_json::{json, Map, Value};

/// What one trace recorded.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FrameSamples {
    /// When each frame started rendering (seconds, one monotonic clock).
    pub starts: Vec<f64>,
    /// Each frame's own cost: from its render's start to the end of its draw (milliseconds).
    pub costs_ms: Vec<f64>,
    /// The display's refresh rate (Hz).
    pub refresh_hz: f64,
}

/// `p` (0–1) of `values`, nearest rank; 0 for none.
pub fn percentile(values: &[f64], p: f64) -> f64 {
    if values.is_empty() {
        return 0.0;
    }
    let mut sorted = values.to_vec();
    sorted.sort_by(f64::total_cmp);
    let rank = ((p * sorted.len() as f64).ceil() as usize).clamp(1, sorted.len());
    sorted[rank - 1]
}

fn summary(values: &[f64]) -> Value {
    let round = |v: f64| (v * 100.0).round() / 100.0;
    json!({
        "p50": round(percentile(values, 0.50)),
        "p95": round(percentile(values, 0.95)),
        "max": round(values.iter().copied().fold(0.0, f64::max)),
    })
}

impl FrameSamples {
    /// The intervals between consecutive frames (milliseconds).
    pub fn intervals_ms(&self) -> Vec<f64> {
        self.starts
            .windows(2)
            .map(|pair| (pair[1] - pair[0]) * 1000.0)
            .collect()
    }

    /// The refresh interval (milliseconds); 60 Hz when the rate is unknown.
    pub fn period_ms(&self) -> f64 {
        1000.0
            / if self.refresh_hz > 0.0 {
                self.refresh_hz
            } else {
                60.0
            }
    }

    /// Refreshes that passed with no new frame: an interval of n refreshes drops n − 1 (an
    /// interval within half a refresh of one counts as one).
    pub fn dropped(&self) -> u64 {
        let period = self.period_ms();
        self.intervals_ms()
            .iter()
            .map(|interval| ((interval / period).round() as u64).saturating_sub(1))
            .sum()
    }

    /// The report: the rate, the intervals' and the costs' p50 / p95 / max, how many intervals
    /// are over 2 × the refresh interval (§6's bar: none), and the frames dropped.
    pub fn report(&self) -> Map<String, Value> {
        let intervals = self.intervals_ms();
        let period = self.period_ms();
        let over = intervals
            .iter()
            .filter(|interval| **interval > 2.0 * period)
            .count();
        let mut report = Map::new();
        report.insert("refresh_hz".into(), json!(self.refresh_hz));
        report.insert("period_ms".into(), json!((period * 100.0).round() / 100.0));
        report.insert("frames".into(), json!(self.starts.len()));
        report.insert("interval_ms".into(), summary(&intervals));
        report.insert("cost_ms".into(), summary(&self.costs_ms));
        report.insert("over_2x".into(), json!(over));
        // The slow frames themselves: where each sits, its interval and the cost of the frame
        // that started it (long: the frame's own work; short: time spent elsewhere).
        let slow: Vec<Value> = intervals
            .iter()
            .enumerate()
            .filter(|(_, interval)| **interval > 1.5 * period)
            .take(20)
            .map(|(index, interval)| {
                json!({
                    "frame": index + 1,
                    "interval_ms": (interval * 100.0).round() / 100.0,
                    "cost_ms": self.costs_ms.get(index).map(|cost| (cost * 100.0).round() / 100.0),
                })
            })
            .collect();
        report.insert("slow".into(), Value::Array(slow));
        report.insert("dropped".into(), json!(self.dropped()));
        report
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_steady_120_hz_run_drops_nothing_and_a_gap_counts_its_refreshes() {
        let period = 1.0 / 120.0;
        let mut starts: Vec<f64> = (0..10).map(|n| n as f64 * period).collect();
        let steady = FrameSamples {
            starts: starts.clone(),
            costs_ms: vec![2.0; 10],
            refresh_hz: 120.0,
        };
        assert_eq!(steady.dropped(), 0);
        let report = steady.report();
        assert_eq!(report["over_2x"], json!(0));
        assert_eq!(report["interval_ms"]["p50"], json!(8.33));
        // A frame three refreshes after the last: two dropped, and over 2 × the interval.
        starts.push(starts[9] + 3.0 * period);
        let gap = FrameSamples {
            starts,
            costs_ms: vec![2.0; 11],
            refresh_hz: 120.0,
        };
        assert_eq!(gap.dropped(), 2);
        assert_eq!(gap.report()["over_2x"], json!(1));
    }

    #[test]
    fn percentiles_take_the_nearest_rank() {
        let values: Vec<f64> = (1..=100).map(f64::from).collect();
        assert_eq!(percentile(&values, 0.5), 50.0);
        assert_eq!(percentile(&values, 0.95), 95.0);
        assert_eq!(percentile(&[], 0.95), 0.0);
    }
}
