//! Network realism: latency, jitter, a bandwidth cap and a failure rate for artwork, and latency
//! for the API, so a client's art cache, skeletons and placeholders can be watched under slow or
//! flaky art. Set at start (`--art-latency-ms` …) or at run time (`POST /__fake/scenario`
//! `{"network": {…}}`); all zero by default.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use serde_json::{json, Value};

use crate::genart::Rng;

/// The knobs. Zero is off.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Network {
    /// Added before every artwork response's first byte.
    pub art_latency_ms: u64,
    /// Up to this much more, uniformly.
    pub art_jitter_ms: u64,
    /// Artwork bodies are sent at this rate (kilobits per second, per response); 0 unlimited.
    pub art_bandwidth_kbps: u64,
    /// This fraction of artwork requests (0 to 1) fail, half `404 not_found` (final: the client
    /// shows no art) and half `500 internal` (retried after its backoff).
    pub art_fail_rate: f64,
    /// Added before every authenticated `/v1` response.
    pub api_latency_ms: u64,
    /// Up to this much more, uniformly.
    pub api_jitter_ms: u64,
}

/// The longest latency or jitter a knob takes: a minute.
pub const MAX_DELAY_MS: u64 = 60_000;

/// The JSON keys, also the CLI flags' names (`art_latency_ms` is `--art-latency-ms`).
pub const KEYS: [&str; 6] = [
    "art_latency_ms",
    "art_jitter_ms",
    "art_bandwidth_kbps",
    "art_fail_rate",
    "api_latency_ms",
    "api_jitter_ms",
];

impl Network {
    /// Apply one knob by key; `Err` for an unknown key or a bad value.
    pub fn set(&mut self, key: &str, value: &Value) -> Result<(), String> {
        let whole = || {
            value
                .as_u64()
                .ok_or_else(|| format!("network.{key} must be a whole number"))
        };
        // A delay is at most a minute: a typo must not hang every request for hours.
        let delay = || {
            whole().and_then(|ms| {
                if ms <= MAX_DELAY_MS {
                    Ok(ms)
                } else {
                    Err(format!("network.{key} is at most {MAX_DELAY_MS} ms"))
                }
            })
        };
        match key {
            "art_latency_ms" => self.art_latency_ms = delay()?,
            "art_jitter_ms" => self.art_jitter_ms = delay()?,
            "art_bandwidth_kbps" => self.art_bandwidth_kbps = whole()?,
            "api_latency_ms" => self.api_latency_ms = delay()?,
            "api_jitter_ms" => self.api_jitter_ms = delay()?,
            "art_fail_rate" => {
                let rate = value
                    .as_f64()
                    .filter(|rate| (0.0..=1.0).contains(rate))
                    .ok_or_else(|| "network.art_fail_rate must be 0 to 1".to_owned())?;
                self.art_fail_rate = rate;
            }
            other => {
                return Err(format!(
                    "unknown network knob `{other}`; one of: {}",
                    KEYS.join(", ")
                ))
            }
        }
        Ok(())
    }

    /// This with every key of `body` (an object) applied; keys not named keep their value.
    pub fn merged(mut self, body: &Value) -> Result<Network, String> {
        let fields = body
            .as_object()
            .ok_or_else(|| "network must be an object".to_owned())?;
        for (key, value) in fields {
            self.set(key, value)?;
        }
        Ok(self)
    }

    pub fn to_json(self) -> Value {
        json!({
            "art_latency_ms": self.art_latency_ms,
            "art_jitter_ms": self.art_jitter_ms,
            "art_bandwidth_kbps": self.art_bandwidth_kbps,
            "art_fail_rate": self.art_fail_rate,
            "api_latency_ms": self.api_latency_ms,
            "api_jitter_ms": self.api_jitter_ms,
        })
    }
}

/// The dice: a counter run through SplitMix, so concurrent requests each get their own roll.
#[derive(Debug, Default)]
pub struct Dice(AtomicU64);

impl Dice {
    /// Uniform in `0.0..1.0`.
    pub fn roll(&self) -> f64 {
        Rng::new(self.0.fetch_add(1, Ordering::Relaxed)).unit()
    }

    /// `base` plus up to `jitter` more.
    pub fn delay(&self, base_ms: u64, jitter_ms: u64) -> Duration {
        let extra = if jitter_ms == 0 {
            0
        } else {
            (self.roll() * (jitter_ms + 1) as f64) as u64
        };
        Duration::from_millis(base_ms + extra)
    }
}
