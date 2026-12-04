//! Constructor helpers + constants for the generated control-plane wire models.
//!
//! Track A3 **deleted** the hand-rolled request/response structs that used to live here
//! (`User`, `AuthSession`, `App`, `StreamSpec`, `SessionState`, `Session`, `SignalingCoords`,
//! `LaunchRequest`, `LaunchResponse`, `DeviceReport`, `SessionMetrics`, `MetricSample`,
//! `SessionStatsBatch`) — every one is now generated from `protocol/openapi.yaml` into
//! [`crate::api`] and re-exported by [`super`]. This module keeps only the small conveniences
//! the generated types don't provide:
//!
//! - the native-client `client_type` default on a launch ([`LaunchRequest::native`]);
//! - the native reporter tag on a stats batch ([`StatsRequest::native`]);
//! - the device-report constructor ([`DeviceUpsert::for_capabilities`]);
//! - the per-request sample cap ([`MAX_STATS_SAMPLES_PER_REQUEST`]).
//!
//! These are inherent-method extensions on the generated types (legal because the types are
//! defined in this same crate); they encode client policy, not contract shape, so they belong
//! here rather than in the regenerated `api::generated`.

use crate::api::{
    DeviceUpsert, LaunchRequest, LaunchRequestClientType, StatsRequest, StatsRequestClient,
    StatsRequestSamplesItem,
};
use uuid::Uuid;

/// The maximum samples a single `POST /v1/sessions/{id}/stats` request may carry
/// (`control-api.md`: ≤ 64 samples / ≤ 32 KB per request). The producer chunks larger batches.
pub const MAX_STATS_SAMPLES_PER_REQUEST: usize = 64;

/// The largest `POST /v1/sessions/{id}/stats` body, in bytes (`control-api.md`: ≤ 32 KB). The
/// server drops a body above it, so the producer splits before it gets there.
pub const MAX_STATS_BODY_BYTES: usize = 32 * 1024;

impl LaunchRequest {
    /// A launch by app id with no profile or override, declaring `client_type: "native"`.
    ///
    /// This crate **is** the native client (PB-3): native profile lift requires the launch to
    /// declare `client_type: "native"` **and** a matching stored device probe
    /// (`control-api.md` §B.6). Absent/anything-else server-side floors to constrained-baseline,
    /// so defaulting to native here is the safe, optimal choice.
    ///
    /// It sends **no** `transport` (a developer switch, amendment 58) and no `pyrowave`; the
    /// player adds `pyrowave: true` only for the user's PyroWave pick (OF2-P). Absent, the
    /// launch profile decides, but a WebTransport session is only ever chosen when the device's
    /// fresh probe reports `webtransport.available` and `webtransport.datagrams` true
    /// (control-api.md §`POST /v1/sessions` — `transport`, "The choice"). Photon's probe never
    /// carries those keys, so an absent `transport` always resolves to `webrtc`
    /// (`transport_reason: device_no_webtransport`). The response is still checked as a backstop.
    pub fn native(app_id: Uuid) -> Self {
        LaunchRequest {
            app_id,
            mic: None,
            profile_id: None,
            stream: None,
            client_type: Some(LaunchRequestClientType::Native),
            pyrowave: None,
            transport: None,
        }
    }

    /// A launch by app id selecting a user-facing profile, declaring `client_type: "native"`.
    pub fn native_with_profile(app_id: Uuid, profile_id: impl Into<String>) -> Self {
        LaunchRequest {
            app_id,
            mic: None,
            profile_id: Some(profile_id.into()),
            stream: None,
            client_type: Some(LaunchRequestClientType::Native),
            pyrowave: None,
            transport: None,
        }
    }
}

impl StatsRequest {
    /// A native-tagged stats batch (`client: "native"` → `session_metrics.source = "native"`
    /// server-side). An unrecognized `client` value is **rejected** (not coerced), so this is only
    /// ever `"native"` (or omitted → server default `"browser"`).
    pub fn native(samples: Vec<StatsRequestSamplesItem>) -> Self {
        StatsRequest {
            client: Some(StatsRequestClient::Native),
            samples,
        }
    }
}

/// A stats batch split into requests the server will accept, plus what could not be sent.
#[derive(Debug, Clone)]
pub struct BoundedStats {
    pub requests: Vec<StatsRequest>,
    /// Samples dropped client-side: one that is alone over [`MAX_STATS_BODY_BYTES`] (the server
    /// rejects it, and a rejected flush backs the whole reporter off), or that cannot be
    /// serialized at all.
    pub dropped: usize,
}

impl StatsRequest {
    /// Split into requests that each carry at most [`MAX_STATS_SAMPLES_PER_REQUEST`] samples
    /// **and** serialize to at most [`MAX_STATS_BODY_BYTES`], preserving order and the `client`
    /// discriminator. A sample that on its own exceeds the byte bound, or fails to serialize, is
    /// counted in [`BoundedStats::dropped`] rather than sent.
    pub fn into_bounded(self) -> BoundedStats {
        let StatsRequest { client, samples } = self;
        let envelope = StatsRequest {
            client: client.clone(),
            samples: Vec::new(),
        };
        // `{"client":"native","samples":[]}` -- the samples' own bytes and their commas are added.
        let envelope_bytes = serde_json::to_vec(&envelope).map_or(usize::MAX, |body| body.len());
        let mut requests = Vec::new();
        let mut dropped = 0;
        let mut current: Vec<StatsRequestSamplesItem> = Vec::new();
        let mut current_bytes = envelope_bytes;
        for sample in samples {
            // A serialization error is "too big to send", never "free".
            let sample_bytes = serde_json::to_vec(&sample).map_or(usize::MAX, |body| body.len());
            if envelope_bytes.saturating_add(sample_bytes) > MAX_STATS_BODY_BYTES {
                dropped += 1;
                continue;
            }
            let comma = usize::from(!current.is_empty());
            let full = current.len() >= MAX_STATS_SAMPLES_PER_REQUEST
                || current_bytes + comma + sample_bytes > MAX_STATS_BODY_BYTES;
            if full && !current.is_empty() {
                requests.push(StatsRequest {
                    client: client.clone(),
                    samples: std::mem::take(&mut current),
                });
                current_bytes = envelope_bytes;
            }
            current_bytes += usize::from(!current.is_empty()) + sample_bytes;
            current.push(sample);
        }
        if !current.is_empty() {
            requests.push(StatsRequest {
                client,
                samples: current,
            });
        }
        BoundedStats { requests, dropped }
    }

    /// [`Self::into_bounded`]'s requests, discarding the dropped count.
    pub fn into_bounded_requests(self) -> Vec<StatsRequest> {
        self.into_bounded().requests
    }
}

impl DeviceUpsert {
    /// Build a device capability report (`POST /v1/me/devices`) from a device key and a
    /// `capabilities` JSON blob (`native-client.md`). The `capabilities` object is kept opaque on
    /// purpose: the column is deliberately schema-free and the report is an append-only superset,
    /// so the core does not pin its inner shape. A non-object `capabilities` value collapses to an
    /// empty object (the report producer always passes an object — see [`crate::capability`]).
    pub fn for_capabilities(
        device_key: impl Into<String>,
        capabilities: serde_json::Value,
    ) -> Self {
        DeviceUpsert {
            device_key: Some(device_key.into()),
            capabilities: match capabilities {
                serde_json::Value::Object(map) => map,
                _ => serde_json::Map::new(),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_launch_omits_absent_optionals_and_declares_native() {
        let req = LaunchRequest::native(Uuid::nil());
        let v = serde_json::to_value(&req).unwrap();
        assert_eq!(
            v,
            serde_json::json!({
                "app_id": "00000000-0000-0000-0000-000000000000",
                "client_type": "native"
            })
        );
    }

    #[test]
    fn native_launches_send_neither_transport_nor_pyrowave() {
        // ACC-41 / P06-015: phase 1 never asks for a transport or PyroWave. The probe never
        // claims WebTransport, so the server resolves an absent `transport` to webrtc.
        for req in [
            LaunchRequest::native(Uuid::nil()),
            LaunchRequest::native_with_profile(Uuid::nil(), "1080p60"),
        ] {
            let v = serde_json::to_value(&req).unwrap();
            assert!(v.get("transport").is_none(), "transport must be omitted");
            assert!(v.get("pyrowave").is_none(), "pyrowave must be omitted");
            assert_eq!(v["client_type"], "native");
        }
    }

    #[test]
    fn the_profile_launch_body_is_pinned() {
        // Golden (ACC-41 / P06-015): exactly these keys.
        let req = LaunchRequest::native_with_profile(Uuid::nil(), "1080p60");
        assert_eq!(
            serde_json::to_value(&req).unwrap(),
            serde_json::json!({
                "app_id": "00000000-0000-0000-0000-000000000000",
                "profile_id": "1080p60",
                "client_type": "native"
            })
        );
    }

    #[test]
    fn native_with_profile_carries_profile_and_native() {
        let req = LaunchRequest::native_with_profile(Uuid::nil(), "1080p60");
        let v = serde_json::to_value(&req).unwrap();
        assert_eq!(v["profile_id"], "1080p60");
        assert_eq!(v["client_type"], "native");
        assert!(v.get("stream").is_none(), "absent stream must be omitted");
    }

    #[test]
    fn raw_launch_omits_client_type_when_none() {
        let req = LaunchRequest {
            app_id: Uuid::nil(),
            mic: None,
            profile_id: None,
            stream: None,
            client_type: None,
            pyrowave: None,
            transport: None,
        };
        let v = serde_json::to_value(&req).unwrap();
        assert!(
            v.get("client_type").is_none(),
            "absent client_type must be omitted, not sent as null"
        );
    }

    #[test]
    fn native_stats_batch_tags_native() {
        let batch = StatsRequest::native(vec![]);
        let v = serde_json::to_value(&batch).unwrap();
        assert_eq!(v["client"], "native");
    }

    fn fat_sample(ts: i64, reason_len: usize) -> StatsRequestSamplesItem {
        StatsRequestSamplesItem {
            ts_unix_ms: ts,
            metrics: Default::default(),
            client_health: None,
            client_health_reason: Some("x".repeat(reason_len)),
            codec_mime_type: None,
            device_key: None,
        }
    }

    #[test]
    fn bounded_requests_split_at_64_samples() {
        let batch = StatsRequest::native((0..130).map(|i| fat_sample(i, 0)).collect());
        let sizes: Vec<_> = batch
            .into_bounded_requests()
            .iter()
            .map(|r| r.samples.len())
            .collect();
        assert_eq!(sizes, vec![64, 64, 2]);
    }

    #[test]
    fn bounded_requests_split_before_32_kb_and_stay_in_order() {
        // 40 samples of ~1.5 KB each is ~60 KB: well under 64 samples, well over 32 KB.
        let batch = StatsRequest::native((0..40).map(|i| fat_sample(i, 1_500)).collect());
        let requests = batch.into_bounded_requests();
        assert!(requests.len() >= 2, "60 KB cannot fit one request");
        let mut ts = 0;
        for request in &requests {
            let bytes = serde_json::to_vec(request).unwrap().len();
            assert!(bytes <= MAX_STATS_BODY_BYTES, "{bytes} bytes");
            assert_eq!(request.client, Some(StatsRequestClient::Native));
            for sample in &request.samples {
                assert_eq!(sample.ts_unix_ms, ts);
                ts += 1;
            }
        }
        assert_eq!(ts, 40);
    }

    #[test]
    fn an_oversized_single_sample_is_dropped_and_counted_not_sent() {
        let batch = StatsRequest::native(vec![fat_sample(0, 40_000), fat_sample(1, 10)]);
        let bounded = batch.into_bounded();
        assert_eq!(bounded.dropped, 1);
        assert_eq!(bounded.requests.len(), 1);
        assert_eq!(bounded.requests[0].samples[0].ts_unix_ms, 1);
    }

    #[test]
    fn empty_batch_yields_no_requests() {
        assert!(StatsRequest::native(vec![])
            .into_bounded_requests()
            .is_empty());
    }

    #[test]
    fn device_upsert_from_capabilities_object_round_trips() {
        let caps = serde_json::json!({ "report_version": 1, "client_type": "native" });
        let up = DeviceUpsert::for_capabilities("dev-key-1", caps);
        let v = serde_json::to_value(&up).unwrap();
        assert_eq!(v["device_key"], "dev-key-1");
        assert_eq!(v["capabilities"]["report_version"], 1);
    }
}
