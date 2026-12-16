//! Receiver feedback for congestion control (`transport-webtransport.md` §Feedback, amendments
//! 93 and 96): every `pkt_seq`'s arrival time, reported every 50 ms while datagrams arrive.
//! Under PyroWave this is what the agent's rate follows (`codec-pyrowave.md` §Rate).

use crate::timing::{Duration, Instant};
use std::collections::VecDeque;

use base64::Engine;
use serde_json::{json, Value};

use super::wire::after32;

/// §Feedback: every 50 ms (20–100) while datagrams arrive.
pub const FEEDBACK_INTERVAL: Duration = Duration::from_millis(50);
/// A datagram is reported only once it is this old, so one reordered by less is not a loss.
pub const REORDER_HOLD: Duration = Duration::from_millis(5);
/// At most this many `pkt_seq`s per message.
pub const MAX_COUNT: usize = 8192;
/// Arrival offsets are in 50 µs units; this one means not received (yet).
pub const NOT_RECEIVED: u16 = 0xffff;

#[derive(Debug)]
pub struct FeedbackRecorder {
    origin: Instant,
    /// The first `pkt_seq` not yet reported.
    base: Option<u32>,
    /// Arrival time (µs since `origin`) per `pkt_seq` from `base`.
    arrivals: VecDeque<Option<u64>>,
    seq: u32,
    bytes: u64,
    last_sent: Option<Instant>,
}

impl FeedbackRecorder {
    pub fn new(origin: Instant) -> Self {
        FeedbackRecorder {
            origin,
            base: None,
            arrivals: VecDeque::new(),
            seq: 0,
            bytes: 0,
            last_sent: None,
        }
    }

    fn us(&self, t: Instant) -> u64 {
        t.duration_since(self.origin).as_micros() as u64
    }

    /// A datagram with `pkt_seq` was read from the connection now (before any hold).
    pub fn record(&mut self, pkt_seq: u32, bytes: usize, now: Instant) {
        self.bytes += bytes as u64;
        let t = self.us(now);
        let base = *self.base.get_or_insert(pkt_seq);
        if !after32(pkt_seq, base) && pkt_seq != base {
            return; // already reported
        }
        let off = pkt_seq.wrapping_sub(base) as usize;
        if off >= 4 * MAX_COUNT {
            // An outage longer than any message reports: start again here.
            self.base = Some(pkt_seq);
            self.arrivals.clear();
            self.arrivals.push_back(Some(t));
            return;
        }
        if self.arrivals.len() <= off {
            self.arrivals.resize(off + 1, None);
        }
        self.arrivals[off].get_or_insert(t);
    }

    /// The next `feedback` message, when one is due and there is something to report.
    pub fn build(&mut self, now: Instant, decoded: Option<u16>) -> Option<Value> {
        if self
            .last_sent
            .is_some_and(|t| now.duration_since(t) < FEEDBACK_INTERVAL)
        {
            return None;
        }
        let base = self.base?;
        let settled = self.us(now).saturating_sub(REORDER_HOLD.as_micros() as u64);
        // Report up to the last datagram that arrived before the hold.
        let end = self
            .arrivals
            .iter()
            .rposition(|a| a.is_some_and(|t| t <= settled))?
            + 1;
        let count = end.min(MAX_COUNT);
        let reported: Vec<Option<u64>> = self.arrivals.drain(..count).collect();
        let ref_us = reported.iter().flatten().copied().min().unwrap_or(settled);
        let mut packed = Vec::with_capacity(count * 2);
        let mut lost = 0;
        for a in &reported {
            let v = match a {
                Some(t) => ((t - ref_us) / 50).min(u64::from(NOT_RECEIVED - 1)) as u16,
                None => {
                    lost += 1;
                    NOT_RECEIVED
                }
            };
            packed.extend(v.to_le_bytes());
        }
        let interval_ms = self
            .last_sent
            .map_or(FEEDBACK_INTERVAL, |t| now.duration_since(t))
            .as_millis()
            .max(1) as u64;
        let recv_kbps = self.bytes * 8 / interval_ms;
        self.bytes = 0;
        self.last_sent = Some(now);
        self.base = Some(base.wrapping_add(count as u32));
        self.seq += 1;
        let mut msg = json!({
            "type": "feedback", "seq": self.seq, "first_pkt_seq": base, "count": count,
            "ref_us": ref_us, "arrivals_b64": base64::engine::general_purpose::STANDARD.encode(packed),
            "recv_kbps": recv_kbps, "lost": lost, "interval_ms": interval_ms,
        });
        if let Some(d) = decoded {
            msg["decoded"] = json!(d);
        }
        Some(msg)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn arrivals(msg: &Value) -> Vec<u16> {
        let b = base64::engine::general_purpose::STANDARD
            .decode(msg["arrivals_b64"].as_str().unwrap())
            .unwrap();
        b.chunks(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect()
    }

    #[test]
    fn reports_every_pkt_seq_with_offsets_and_gaps() {
        let t0 = Instant::now();
        let mut f = FeedbackRecorder::new(t0);
        f.record(100, 1000, t0);
        f.record(102, 1000, t0 + Duration::from_micros(500));
        f.record(101, 1000, t0 + Duration::from_micros(1000)); // reordered
        f.record(104, 1000, t0 + Duration::from_micros(1500));
        let m = f.build(t0 + Duration::from_millis(10), Some(7)).unwrap();
        assert_eq!(m["first_pkt_seq"], 100);
        assert_eq!(m["count"], 5);
        assert_eq!(arrivals(&m), vec![0, 20, 10, NOT_RECEIVED, 30]);
        assert_eq!(m["lost"], 1);
        assert_eq!(m["decoded"], 7);
        // Not again before the interval.
        f.record(105, 10, t0 + Duration::from_millis(11));
        assert!(f.build(t0 + Duration::from_millis(20), None).is_none());
        let m = f.build(t0 + Duration::from_millis(61), None).unwrap();
        assert_eq!(m["first_pkt_seq"], 105, "consecutive messages leave no gap");
        assert!(m.get("decoded").is_none());
    }

    #[test]
    fn a_datagram_inside_the_reorder_hold_waits() {
        let t0 = Instant::now();
        let mut f = FeedbackRecorder::new(t0);
        f.record(u32::MAX, 10, t0);
        f.record(1, 10, t0 + Duration::from_millis(9));
        let m = f.build(t0 + Duration::from_millis(10), None).unwrap();
        assert_eq!(
            m["count"], 1,
            "pkt_seq 1 is still inside the hold, and 0 not yet a loss"
        );
    }
}
