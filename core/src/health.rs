//! Client health self-classification (P9-07) — a faithful Rust port of the web client's
//! AS10-11 classifier (`quasar` `web/src/webrtc/clientHealth.ts`).
//!
//! The native client classifies its own playback health into one of five classes and reports it
//! (with a short reason) alongside its live metrics. The server **stores** the class verbatim and
//! never re-derives it — one health vocabulary shared by both clients.
//!
//! ## HARD INVARIANT: health NEVER drives ABR
//! This classification is for **surfacing only** (admin drill-down, diagnostics). It must never
//! feed the server's adaptive-bitrate decision — mirrors the hard invariant at
//! `web/src/webrtc/clientHealth.ts:6-8`.
//!
//! ## Hidden-first
//! `backgrounded_or_hidden` is checked **before everything else**. A backgrounded window stops
//! delivering frames (present fps collapses, freezes spike), which is the #1 false-positive for
//! the perf classes — so "hidden" must preempt them (`clientHealth.ts:9-12`).
//!
//! ## Stateless
//! [`classify`] is a **pure function** of one telemetry snapshot: no hysteresis, no counters, no
//! cooldown. Recovery to `smooth` is immediate once the inputs are healthy. Any last-class memory
//! (for change detection / logging) is the caller's, exactly as `telemetry.ts` holds it.

use serde::{Deserialize, Serialize};

/// Present-interval standard-deviation degraded threshold, ms (`clientHealth.ts` `PRESENT_SD_DEGRADED_MS`).
const PRESENT_SD_DEGRADED_MS: f64 = 28.0;
/// Present-interval p95 degraded threshold, ms (`PRESENT_P95_DEGRADED_MS`).
const PRESENT_P95_DEGRADED_MS: f64 = 45.0;
/// Freeze-count degraded threshold (`FREEZE_DEGRADED_COUNT`).
const FREEZE_DEGRADED_COUNT: u32 = 2;
/// Fraction of the per-frame budget the decode time may reach before "degrading"
/// (`DECODE_BUDGET_FRACTION`).
const DECODE_BUDGET_FRACTION: f64 = 0.85;
/// Absolute decode ceiling used when no per-profile frame budget is known, ms
/// (`DECODE_ABS_CEILING_MS`).
const DECODE_ABS_CEILING_MS: f64 = 25.0;

/// The five client-health classes (`native-client.md` §Health; `clientHealth.ts:17-22`). Serialized
/// in the exact snake_case wire forms the server stores.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClientHealth {
    /// Nominal playback.
    Smooth,
    /// Decode time is saturating the per-frame budget.
    DecodeDegrading,
    /// Presentation pacing is degraded (judder / freezes).
    PresentationDegrading,
    /// The window is backgrounded/hidden — checked first (preempts the perf classes).
    BackgroundedOrHidden,
    /// The client cannot decode the stream (hard decode failure).
    ClientUnsupported,
}

impl ClientHealth {
    /// The wire string the server stores (`smooth`, `decode_degrading`, …).
    pub fn as_str(self) -> &'static str {
        match self {
            ClientHealth::Smooth => "smooth",
            ClientHealth::DecodeDegrading => "decode_degrading",
            ClientHealth::PresentationDegrading => "presentation_degrading",
            ClientHealth::BackgroundedOrHidden => "backgrounded_or_hidden",
            ClientHealth::ClientUnsupported => "client_unsupported",
        }
    }
}

/// The telemetry snapshot [`classify`] evaluates. Thresholded metrics are `Option`: `None` means
/// "not measured this tick" and the corresponding rule is skipped (null-check semantics, matching
/// `clientHealth.ts`). Reserved-but-unused-today inputs from the web type (`frames_dropped`,
/// `playout_target_ms`) are intentionally omitted rather than carried dead.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct HealthInputs {
    /// Mean per-frame decode time, ms.
    pub decode_ms: Option<f64>,
    /// Present-interval standard deviation, ms.
    pub present_sd_ms: Option<f64>,
    /// Present-interval p95, ms.
    pub present_p95_ms: Option<f64>,
    /// Freeze events observed this window.
    pub freeze_count: u32,
    /// Whether the render surface is backgrounded/hidden.
    pub is_hidden: bool,
    /// The per-profile frame budget, ms (e.g. 16.6 for 60 fps); `None`/`<=0` ⇒ use the absolute
    /// ceiling ([`DECODE_ABS_CEILING_MS`]).
    pub profile_frame_budget_ms: Option<f64>,
    /// Set when the decoder hard-failed on the stream.
    pub decode_failed: bool,
}

/// A classification result: the class plus a short machine-ish reason (empty for `smooth`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HealthResult {
    /// The classified health.
    pub class: ClientHealth,
    /// A short reason surfaced in admin diagnostics (`""` when smooth).
    pub reason: String,
}

impl HealthResult {
    fn new(class: ClientHealth, reason: impl Into<String>) -> Self {
        HealthResult {
            class,
            reason: reason.into(),
        }
    }
}

/// Classify one telemetry snapshot. Pure and stateless; recovery to [`ClientHealth::Smooth`] is
/// immediate once inputs are healthy. Precedence (each comparison `>=`, each thresholded metric
/// null-skipped) exactly follows `clientHealth.ts:99-149`:
///
/// 1. hidden ⇒ `backgrounded_or_hidden` (first, preempts everything)
/// 2. decode failed ⇒ `client_unsupported`
/// 3. `decode_ms >= budget` (budget = `profile_frame_budget_ms * 0.85`, else `25`) ⇒ `decode_degrading`
/// 4. `freeze_count >= 2` **or** `present_sd_ms >= 28` **or** `present_p95_ms >= 45` ⇒ `presentation_degrading`
/// 5. otherwise ⇒ `smooth`
pub fn classify(inp: &HealthInputs) -> HealthResult {
    // 1. Hidden-first.
    if inp.is_hidden {
        return HealthResult::new(
            ClientHealth::BackgroundedOrHidden,
            "render surface backgrounded/hidden",
        );
    }

    // 2. Hard decode failure.
    if inp.decode_failed {
        return HealthResult::new(ClientHealth::ClientUnsupported, "decoder failed on stream");
    }

    // 3. Decode saturation vs the per-frame budget.
    let budget = match inp.profile_frame_budget_ms {
        Some(b) if b > 0.0 => b * DECODE_BUDGET_FRACTION,
        _ => DECODE_ABS_CEILING_MS,
    };
    if let Some(decode_ms) = inp.decode_ms {
        if decode_ms >= budget {
            return HealthResult::new(
                ClientHealth::DecodeDegrading,
                format!("decode {decode_ms:.1}ms >= budget {budget:.1}ms"),
            );
        }
    }

    // 4. Presentation pacing (OR'd, first match wins).
    if inp.freeze_count >= FREEZE_DEGRADED_COUNT {
        return HealthResult::new(
            ClientHealth::PresentationDegrading,
            format!("{} freezes", inp.freeze_count),
        );
    }
    if let Some(sd) = inp.present_sd_ms {
        if sd >= PRESENT_SD_DEGRADED_MS {
            return HealthResult::new(
                ClientHealth::PresentationDegrading,
                format!("present sd {sd:.1}ms >= {PRESENT_SD_DEGRADED_MS:.0}ms"),
            );
        }
    }
    if let Some(p95) = inp.present_p95_ms {
        if p95 >= PRESENT_P95_DEGRADED_MS {
            return HealthResult::new(
                ClientHealth::PresentationDegrading,
                format!("present p95 {p95:.1}ms >= {PRESENT_P95_DEGRADED_MS:.0}ms"),
            );
        }
    }

    // 5. Nominal.
    HealthResult::new(ClientHealth::Smooth, "")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nominal_is_smooth_with_empty_reason() {
        let r = classify(&HealthInputs {
            decode_ms: Some(1.5),
            present_sd_ms: Some(3.0),
            present_p95_ms: Some(18.0),
            profile_frame_budget_ms: Some(16.6),
            ..Default::default()
        });
        assert_eq!(r.class, ClientHealth::Smooth);
        assert_eq!(r.reason, "");
    }

    #[test]
    fn all_null_metrics_recover_to_smooth_immediately() {
        // Stateless recovery: a healthy (here: unmeasured) snapshot is smooth regardless of history.
        let r = classify(&HealthInputs::default());
        assert_eq!(r.class, ClientHealth::Smooth);
    }

    #[test]
    fn hidden_preempts_everything_even_bad_metrics() {
        // Hidden-first: even with failing decode + freezes, hidden wins.
        let r = classify(&HealthInputs {
            is_hidden: true,
            decode_failed: true,
            decode_ms: Some(999.0),
            freeze_count: 10,
            present_p95_ms: Some(500.0),
            ..Default::default()
        });
        assert_eq!(r.class, ClientHealth::BackgroundedOrHidden);
    }

    #[test]
    fn decode_failed_is_client_unsupported() {
        let r = classify(&HealthInputs {
            decode_failed: true,
            ..Default::default()
        });
        assert_eq!(r.class, ClientHealth::ClientUnsupported);
    }

    #[test]
    fn decode_saturates_profile_budget() {
        // budget = 16.6 * 0.85 = 14.11; decode 15 >= budget ⇒ degrading.
        let r = classify(&HealthInputs {
            decode_ms: Some(15.0),
            profile_frame_budget_ms: Some(16.6),
            ..Default::default()
        });
        assert_eq!(r.class, ClientHealth::DecodeDegrading);
    }

    #[test]
    fn decode_uses_abs_ceiling_when_no_budget() {
        // No budget ⇒ ceiling 25; decode 24.9 is fine, 25.0 degrades (>=).
        let ok = classify(&HealthInputs {
            decode_ms: Some(24.9),
            ..Default::default()
        });
        assert_eq!(ok.class, ClientHealth::Smooth);
        let bad = classify(&HealthInputs {
            decode_ms: Some(25.0),
            ..Default::default()
        });
        assert_eq!(bad.class, ClientHealth::DecodeDegrading);
    }

    #[test]
    fn decode_preempts_presentation() {
        // Both decode-saturated and freezing: decode (rule 3) wins over presentation (rule 4).
        let r = classify(&HealthInputs {
            decode_ms: Some(30.0),
            freeze_count: 5,
            ..Default::default()
        });
        assert_eq!(r.class, ClientHealth::DecodeDegrading);
    }

    #[test]
    fn presentation_degrades_on_freezes_sd_or_p95() {
        for inp in [
            HealthInputs {
                freeze_count: 2,
                ..Default::default()
            },
            HealthInputs {
                present_sd_ms: Some(28.0),
                ..Default::default()
            },
            HealthInputs {
                present_p95_ms: Some(45.0),
                ..Default::default()
            },
        ] {
            assert_eq!(classify(&inp).class, ClientHealth::PresentationDegrading);
        }
    }

    #[test]
    fn just_below_presentation_thresholds_is_smooth() {
        let r = classify(&HealthInputs {
            freeze_count: 1,
            present_sd_ms: Some(27.9),
            present_p95_ms: Some(44.9),
            ..Default::default()
        });
        assert_eq!(r.class, ClientHealth::Smooth);
    }

    #[test]
    fn wire_strings_match_contract() {
        assert_eq!(ClientHealth::Smooth.as_str(), "smooth");
        assert_eq!(ClientHealth::DecodeDegrading.as_str(), "decode_degrading");
        assert_eq!(
            ClientHealth::PresentationDegrading.as_str(),
            "presentation_degrading"
        );
        assert_eq!(
            ClientHealth::BackgroundedOrHidden.as_str(),
            "backgrounded_or_hidden"
        );
        assert_eq!(
            ClientHealth::ClientUnsupported.as_str(),
            "client_unsupported"
        );
        // serde emits the same snake_case.
        assert_eq!(
            serde_json::to_value(ClientHealth::BackgroundedOrHidden).unwrap(),
            serde_json::json!("backgrounded_or_hidden")
        );
    }
}
