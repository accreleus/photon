//! ACC-45 / P06-019: the body `POST /v1/sessions/{id}/stats` carries, pinned.
//!
//! - a golden body for a fully measured sample (`fixtures/quasar-metrics/stats-native-0.6.golden.json`),
//! - every metric name the client can emit is in Quasar's metric manifest
//!   (`fixtures/quasar-metrics/metrics.json`, provenance in `SOURCE` beside it),
//! - batches stay within 64 samples and 32 KB, and carry running totals.

use super::*;
use crate::stream_health::{Percentiles, PresentCadence};
use serde_json::Value;
use std::collections::BTreeSet;

const MANIFEST: &str = include_str!("../../../fixtures/quasar-metrics/metrics.json");
const MANIFEST_SOURCE: &str = include_str!("../../../fixtures/quasar-metrics/SOURCE");
const OPENAPI: &str = include_str!("../../../protocol/openapi.yaml");
const GOLDEN: &str = include_str!("../../../fixtures/quasar-metrics/stats-native-0.6.golden.json");

/// One window with every stats-relevant measurement present.
fn measured_window() -> StreamHealth {
    StreamHealth {
        packets_lost: Some(12),
        frames_dropped_total: Some(7),
        stale_drops: 2,
        freeze_count: Some(1),
        jitter_held_ms: Some(28.0),
        decode_ms: Some(Percentiles {
            p50: 1.4,
            p95: 2.0,
            samples: 59,
        }),
        present_interval_ms: Some(Percentiles {
            p50: 16.67,
            p95: 18.0,
            samples: 59,
        }),
        present_sigma_ms: Some(2.9),
        present_fps: Some(1000.0 / 16.67),
        cadence: Some(PresentCadence {
            n: 59,
            median_ms: 16.67,
            fps_median: 1000.0 / 16.67,
            p95_ms: 18.0,
            sigma_ms: Some(2.9),
            max_ms: 33.4,
            beat_fraction: 0.02,
            long_frames: 0,
        }),
        audio_concealed_samples: Some(12_000),
        audio_concealment_events: Some(3),
        input_rtt_p50_ms: Some(12.0),
        bitrate_kbps: Some(Percentiles {
            p50: 14_710.4,
            p95: 15_200.0,
            samples: 10,
        }),
        jitter_target_ms: Some(40.0),
        ..StreamHealth::default()
    }
}

fn golden_request() -> StatsRequest {
    let (inputs, telemetry) = health_snapshot_in(
        &measured_window(),
        Some(16.67),
        Some("video/H264"),
        PresentationContext {
            hidden: false,
            display_refresh_hz: Some(120.0),
        },
    );
    let sample = HealthSample {
        observed_at_unix_ms: 1_735_689_600_000,
        inputs,
        telemetry,
    };
    StatsRequest::native(vec![project_health_sample(
        &sample,
        Some("dev-key-1".into()),
    )])
}

#[test]
fn the_native_stats_body_matches_the_golden() {
    let body = serde_json::to_value(golden_request()).unwrap();
    if std::env::var_os("PHOTON_UPDATE_GOLDEN").is_some() {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../fixtures/quasar-metrics/stats-native-0.6.golden.json"
        );
        std::fs::write(path, serde_json::to_string_pretty(&body).unwrap() + "\n").unwrap();
        return;
    }
    let golden: Value = serde_json::from_str(GOLDEN).unwrap();
    assert_eq!(
        body,
        golden,
        "the stats body changed; if intended, regenerate with PHOTON_UPDATE_GOLDEN=1 and review.\nactual:\n{}",
        serde_json::to_string_pretty(&body).unwrap()
    );
}

#[test]
fn the_golden_carries_every_zero_six_key() {
    let golden: Value = serde_json::from_str(GOLDEN).unwrap();
    assert_eq!(golden["client"], "native");
    let metrics = golden["samples"][0]["metrics"].as_object().unwrap();
    for key in [
        "packets_lost",
        "frames_dropped",
        "freeze_count",
        "audio_concealed_samples",
        "audio_concealment_events",
        "present_fps_median",
        "present_interval_median_ms",
        "present_interval_max_ms",
        "present_beat_fraction",
        "present_long_frames",
        "present_n",
        // Telemetry parity (Phase 2): the receive bitrate, the playout target the sample was
        // measured under, and the display's refresh rate.
        "bitrate_kbps",
        "playout_target_ms",
        "display_refresh_hz",
        "is_hidden",
    ] {
        assert!(metrics.contains_key(key), "{key} missing from the body");
    }
}

/// The names the manifest declares for the receiver wire (`source: browser`; the native client
/// "emits the SAME receiver key set as the browser", per the manifest's own readme).
fn receiver_keys() -> BTreeSet<String> {
    let manifest: Value = serde_json::from_str(MANIFEST).unwrap();
    manifest["metrics"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|entry| entry["source"] == "browser")
        .map(|entry| entry["key"].as_str().unwrap().to_string())
        .collect()
}

/// The property names of `components.schemas.BrowserMetrics` in the pinned `openapi.yaml`, read
/// by indentation (no YAML dependency): the schema key sits at four spaces, `properties:` at
/// six, and each property at eight.
fn openapi_browser_metrics_keys() -> BTreeSet<String> {
    let mut lines = OPENAPI
        .lines()
        .skip_while(|line| *line != "    BrowserMetrics:");
    assert!(
        lines.next().is_some(),
        "BrowserMetrics not found in openapi.yaml"
    );
    let mut in_properties = false;
    let mut keys = BTreeSet::new();
    for line in lines {
        let indent = line.len() - line.trim_start().len();
        if !line.trim().is_empty() && indent <= 4 {
            break; // the next schema
        }
        if indent == 6 {
            in_properties = line.trim() == "properties:";
            continue;
        }
        if in_properties && indent == 8 {
            if let Some((key, _)) = line.trim().split_once(':') {
                keys.insert(key.trim().to_string());
            }
        }
    }
    keys
}

/// Every key `BrowserMetrics` can serialize, by populating all of them.
fn every_serializable_key() -> BTreeSet<String> {
    let mut value = serde_json::to_value(BrowserMetrics::default()).unwrap();
    assert!(
        value.as_object().unwrap().is_empty(),
        "defaults are omitted"
    );
    // The list below is asserted equal to the pinned openapi.yaml's `BrowserMetrics.properties`,
    // so a regenerated type or a bumped pin that gains a key fails here rather than silently
    // skipping the manifest check.
    let names = [
        "abs_capture_time_negotiated",
        "audio_concealed_samples",
        "audio_concealment_events",
        "bitrate_kbps",
        "decode_display_ms",
        "decode_ms",
        "display_refresh_hz",
        "encode_ms",
        "fps",
        "frames_dropped",
        "freeze_count",
        "glass_to_glass_ms",
        "input_backpressure",
        "input_channel_buffered_bytes",
        "input_coalesced_per_sec",
        "input_gamepad_count",
        "input_gamepad_send_per_sec",
        "input_mm_per_sec",
        "input_msg_per_sec",
        "input_trace",
        "is_hidden",
        "jitter_buffer_ms",
        // Amendment 113: WebRTC only, accepted by the manifest; Photon does not post it yet.
        "nack_count",
        "network_pacing_ms",
        "packets_lost",
        "playout_target_ms",
        "present_beat_fraction",
        "present_fps",
        "present_fps_median",
        "present_interval_max_ms",
        "present_interval_median_ms",
        "present_interval_p95_ms",
        "present_interval_sd_ms",
        "present_long_frames",
        "present_n",
        // Amendment 113: WebRTC only, accepted by the manifest; Photon does not post it yet.
        "retransmitted_packets_received",
        "rtt_ms",
        "rvfc_capture_time_available",
        "rvfc_capture_to_display_ms",
        // Amendment 113: WebRTC only, accepted by the manifest; Photon does not post it yet.
        "total_freezes_duration_ms",
        "wt_arrival_jitter_ms",
        // Amendment 113: WebTransport only, accepted by the manifest; Photon does not post it yet.
        "wt_audio_arrival_p99_ms",
        "wt_audio_buffer_ms",
        "wt_audio_target_ms",
        "wt_audio_underruns",
        "wt_capture_to_present_ms",
        // Amendment 100: WebTransport only; a WebRTC session never posts it.
        "wt_decode_errors",
        // Amendment 85: WebTransport only; a WebRTC session never posts it.
        "wt_fec_repaired",
        "wt_keyframe_requests",
        // Amendment 113: WebTransport only, accepted by the manifest; Photon does not post them yet.
        "wt_reorder_late_p99_ms",
        "wt_reorder_late_samples",
    ];
    let from_openapi = openapi_browser_metrics_keys();
    let listed: BTreeSet<String> = names.iter().map(|name| name.to_string()).collect();
    assert_eq!(
        listed, from_openapi,
        "the hand-written key list drifted from protocol/openapi.yaml BrowserMetrics"
    );
    let probe: BrowserMetrics = serde_json::from_value(Value::Object(
        names
            .iter()
            .map(|name| (name.to_string(), Value::from(0)))
            .collect(),
    ))
    .unwrap();
    value = serde_json::to_value(probe).unwrap();
    value.as_object().unwrap().keys().cloned().collect()
}

#[test]
fn every_metric_name_photon_emits_is_in_the_quasar_manifest() {
    let known = receiver_keys();
    assert!(
        known.contains("audio_concealed_samples"),
        "manifest not loaded?"
    );

    let golden: Value = serde_json::from_str(GOLDEN).unwrap();
    let emitted: BTreeSet<String> = golden["samples"][0]["metrics"]
        .as_object()
        .unwrap()
        .keys()
        .cloned()
        .collect();
    let unknown: Vec<_> = emitted.difference(&known).collect();
    assert!(
        unknown.is_empty(),
        "metric names Photon emits that the manifest does not list: {unknown:?}"
    );

    // The wire type itself, not just what this release happens to populate: a key the generated
    // `BrowserMetrics` can carry must also be one the manifest knows.
    let possible = every_serializable_key();
    let unknown: Vec<_> = possible.difference(&known).collect();
    assert!(
        unknown.is_empty(),
        "BrowserMetrics keys absent from the manifest: {unknown:?}"
    );
}

#[test]
fn the_manifest_fixture_records_the_quasar_commit_it_was_read_at() {
    let sha = MANIFEST_SOURCE
        .lines()
        .find_map(|line| line.strip_prefix("sha:"))
        .map(str::trim)
        .expect("SOURCE names a sha");
    assert_eq!(sha.len(), 40, "a full commit SHA, not a branch name");
    assert!(sha.chars().all(|c| c.is_ascii_hexdigit()));
    let manifest: Value = serde_json::from_str(MANIFEST).unwrap();
    assert!(manifest["version"].is_string());

    // The copy is byte-for-byte what was read: length and an FNV-1a hash recorded in SOURCE.
    let field = |name: &str| {
        MANIFEST_SOURCE
            .lines()
            .find_map(|line| line.strip_prefix(name))
            .map(str::trim)
            .unwrap_or_else(|| panic!("SOURCE lacks {name}"))
            .to_string()
    };
    assert_eq!(field("bytes:"), MANIFEST.len().to_string());
    let mut hash: u64 = 0xcbf29ce484222325;
    for byte in MANIFEST.bytes() {
        hash = (hash ^ u64::from(byte)).wrapping_mul(0x100000001b3);
    }
    assert_eq!(field("fnv1a64:"), format!("{hash:016x}"));
    assert_eq!(field("blob:").len(), 40);
}

#[test]
fn the_cumulative_keys_are_cumulative_in_the_manifest() {
    // The producer sends running totals for these; the manifest must agree that is their window,
    // or the server would read a total as a rate.
    let manifest: Value = serde_json::from_str(MANIFEST).unwrap();
    for key in [
        "packets_lost",
        "frames_dropped",
        "freeze_count",
        "audio_concealed_samples",
        "audio_concealment_events",
    ] {
        let entry = manifest["metrics"]
            .as_array()
            .unwrap()
            .iter()
            .find(|entry| entry["key"] == key && entry["source"] == "browser")
            .unwrap_or_else(|| panic!("{key} not declared for the receiver wire"));
        assert_eq!(entry["window"], "cumulative", "{key}");
    }
}

#[test]
fn a_dropped_frame_is_reported_as_a_running_total_not_the_window() {
    let window = StreamHealth {
        stale_drops: 2,
        frames_dropped_total: Some(41),
        ..StreamHealth::default()
    };
    let (_, telemetry) = health_snapshot(&window, None, None);
    assert_eq!(telemetry.frames_dropped, Some(41));

    let quiet = StreamHealth::default();
    let (_, telemetry) = health_snapshot(&quiet, None, None);
    assert_eq!(
        telemetry.frames_dropped, None,
        "unmeasured is absent, not 0"
    );
}

#[test]
fn every_present_key_is_omitted_below_five_intervals() {
    // Four intervals in the last second: the 10 s window still has figures, the wire carries no
    // present_* key, and a shell-reported sample that says fewer than five posts no sd/p95 either.
    let window = StreamHealth {
        present_interval_ms: Some(Percentiles {
            p50: 16.0,
            p95: 17.0,
            samples: 4,
        }),
        present_sigma_ms: Some(1.0),
        present_fps: Some(62.5),
        cadence: None,
        ..StreamHealth::default()
    };
    let (inputs, telemetry) = health_snapshot(&window, None, None);
    let sample = HealthSample {
        observed_at_unix_ms: 1,
        inputs,
        telemetry,
    };
    let body = serde_json::to_value(project_health_sample(&sample, None)).unwrap();
    let present: Vec<_> = body["metrics"]
        .as_object()
        .unwrap()
        .keys()
        .filter(|key| key.starts_with("present_"))
        .collect();
    assert!(present.is_empty(), "present_* keys below five: {present:?}");

    let shell = HealthSample {
        observed_at_unix_ms: 1,
        inputs: HealthInputs {
            present_sd_ms: Some(1.0),
            present_p95_ms: Some(17.0),
            ..HealthInputs::default()
        },
        telemetry: StreamTelemetry {
            present_n: Some(4),
            ..StreamTelemetry::default()
        },
    };
    let item = project_health_sample(&shell, None);
    assert_eq!(item.metrics.present_interval_sd_ms, None);
    assert_eq!(item.metrics.present_interval_p95_ms, None);
    // Without a present_n a shell's figures are posted as they always were.
    let shell = HealthSample {
        telemetry: StreamTelemetry::default(),
        ..shell
    };
    assert_eq!(
        project_health_sample(&shell, None)
            .metrics
            .present_interval_sd_ms,
        Some(1.0)
    );
}

#[test]
fn a_stall_with_fewer_than_five_recent_intervals_is_still_classified_as_degraded() {
    // The last second holds one interval (the stall), so there is no cadence block and nothing
    // is posted under present_*; the 10 s window still shows the judder and the classifier,
    // reading the same window as the HUD, sees it.
    let window = StreamHealth {
        present_interval_ms: Some(Percentiles {
            p50: 16.0,
            p95: 900.0,
            samples: 40,
        }),
        present_sigma_ms: Some(150.0),
        cadence: None,
        ..StreamHealth::default()
    };
    let (inputs, telemetry) = health_snapshot(&window, Some(16.6), None);
    let sample = HealthSample {
        observed_at_unix_ms: 1,
        inputs,
        telemetry,
    };
    let item = project_health_sample(&sample, None);
    assert_eq!(
        item.client_health,
        Some(StatsRequestSamplesItemClientHealth::PresentationDegrading)
    );
    assert_eq!(item.metrics.present_interval_sd_ms, None);
    assert_eq!(item.metrics.present_interval_p95_ms, None);
}

#[test]
fn the_wire_freeze_count_is_the_total_while_the_classifier_sees_only_the_window() {
    let window = StreamHealth {
        freeze_count: Some(5),
        freeze_count_window: 0,
        decode_ms: Some(Percentiles {
            p50: 1.0,
            p95: 1.0,
            samples: 10,
        }),
        ..StreamHealth::default()
    };
    let (inputs, telemetry) = health_snapshot(&window, Some(16.6), None);
    assert_eq!(inputs.freeze_count, 0);
    let sample = HealthSample {
        observed_at_unix_ms: 1,
        inputs,
        telemetry,
    };
    let item = project_health_sample(&sample, None);
    assert_eq!(item.metrics.freeze_count, Some(5));
    assert_eq!(
        item.client_health,
        Some(StatsRequestSamplesItemClientHealth::Smooth)
    );
}

#[test]
fn a_full_batch_of_real_samples_is_split_by_bytes_before_it_is_split_by_count() {
    // A fully measured sample is ~560 bytes, so 64 of them (~36 KB) break the 32 KB bound while
    // respecting the 64-sample one. The byte bound is the one that bites on real telemetry.
    let (inputs, telemetry) = health_snapshot(&measured_window(), Some(16.67), Some("video/H264"));
    let sample = HealthSample {
        observed_at_unix_ms: 1_735_689_600_000,
        inputs,
        telemetry,
    };
    let items: Vec<_> = (0..MAX_STATS_SAMPLES_PER_REQUEST + 1)
        .map(|_| project_health_sample(&sample, Some("dev-key-1".into())))
        .collect();
    let requests = StatsRequest::native(items).into_bounded_requests();
    assert!(requests.len() >= 2);
    assert_eq!(
        requests.iter().map(|r| r.samples.len()).sum::<usize>(),
        MAX_STATS_SAMPLES_PER_REQUEST + 1
    );
    for request in &requests {
        assert!(request.samples.len() <= MAX_STATS_SAMPLES_PER_REQUEST);
        let bytes = serde_json::to_vec(request).unwrap().len();
        assert!(
            bytes <= crate::control::MAX_STATS_BODY_BYTES,
            "{bytes} bytes"
        );
    }
}

#[test]
fn a_hidden_window_posts_is_hidden_and_the_backgrounded_class() {
    let (inputs, telemetry) = health_snapshot_in(
        &measured_window(),
        Some(16.67),
        None,
        PresentationContext {
            hidden: true,
            display_refresh_hz: None,
        },
    );
    let item = project_health_sample(
        &HealthSample {
            observed_at_unix_ms: 1,
            inputs,
            telemetry,
        },
        None,
    );
    assert_eq!(item.metrics.is_hidden, Some(1));
    assert_eq!(
        item.client_health,
        Some(StatsRequestSamplesItemClientHealth::BackgroundedOrHidden)
    );
    assert_eq!(item.metrics.display_refresh_hz, None);
}

#[test]
fn no_webtransport_or_agent_only_key_is_ever_posted() {
    // Amendments 79, 81 and 85: `abr_link_rate_kbps` and `wt_fec_overhead_pct`/`wt_fec_kbps` are
    // agent keys, `transport.rtp_mtu_shrunk` an agent event, and `wt_fec_repaired` (like every
    // `wt_*` key) a WebTransport client's. Photon plays WebRTC: none may appear in its samples.
    let body = serde_json::to_value(golden_request()).unwrap();
    let metrics = body["samples"][0]["metrics"].as_object().unwrap();
    for key in metrics.keys() {
        assert!(!key.starts_with("wt_"), "{key} is a WebTransport key");
        assert!(!key.starts_with("abr_"), "{key} is an agent key");
    }
}

#[test]
fn webrtc_play_stats_with_playback_and_rtp_drops_post_no_frames_dropped_key() {
    use crate::media_candidate::{MeasurementSource, MetricSample};
    use crate::stream_health::{browser_stats_metrics, StreamHealthAggregator};

    let mut agg = StreamHealthAggregator::new();
    let sample_json = serde_json::json!({
        "seconds": 2.0,
        "frames": 100,
        "decoded": 100,
        "presented": 50,
        "presentedRatio": 0.5,
        "framesReceived": 105,
        "framesDropped": 5,
        "playbackTotalFrames": 100,
        "playbackDroppedFrames": 50,
        "intervalMs": 40.0,
        "kbps": 8_000.0,
        "decodeMs": 4.0,
        "lost": 0
    });
    let at_ns: u64 = 3_000_000_000;
    let metrics: Vec<MetricSample> = browser_stats_metrics(&sample_json)
        .into_iter()
        .map(|(name, value, before)| MetricSample {
            name,
            source: MeasurementSource::CandidateInternal,
            observed_at_ns: at_ns.saturating_sub(u64::try_from(before.as_nanos()).unwrap_or(0)),
            value,
        })
        .collect();
    agg.ingest(&metrics);
    let summary = agg.summarize(Some(16.67));
    assert_eq!(summary.stale_drops, 0);
    assert_eq!(summary.frames_dropped_total, None);

    let (inputs, telemetry) = health_snapshot(&summary, Some(16.67), Some("video/H264"));
    let item = project_health_sample(
        &HealthSample {
            observed_at_unix_ms: 1_735_689_600_000,
            inputs,
            telemetry,
        },
        Some("dev-key-1".into()),
    );
    let body = serde_json::to_value(StatsRequest::native(vec![item])).unwrap();
    let posted = body["samples"][0]["metrics"].as_object().unwrap();
    assert!(
        !posted.contains_key("frames_dropped"),
        "WebRTC /play stats post must not carry frames_dropped, got {posted:?}"
    );
}

#[test]
fn webrtc_play_stats_post_playout_target_ms_on_the_wire() {
    use crate::media_candidate::{MeasurementSource, MetricName, MetricSample};
    use crate::stream_health::{browser_stats_metrics, StreamHealthAggregator};

    let mut agg = StreamHealthAggregator::new();
    let sample_json = serde_json::json!({
        "seconds": 0.5,
        "frames": 30,
        "decoded": 30,
        "presented": 30,
        "presentedRatio": 1.0,
        "intervalMs": 16.67,
        "kbps": 8_000.0,
        "decodeMs": 4.0,
        "lost": 0,
        "playoutTargetMs": 75.0
    });
    let at_ns: u64 = 3_000_000_000;
    let metrics: Vec<MetricSample> = browser_stats_metrics(&sample_json)
        .into_iter()
        .map(|(name, value, before)| MetricSample {
            name,
            source: MeasurementSource::CandidateInternal,
            observed_at_ns: at_ns.saturating_sub(u64::try_from(before.as_nanos()).unwrap_or(0)),
            value,
        })
        .collect();
    agg.ingest(&metrics);
    let summary = agg.summarize(Some(16.67));
    assert_eq!(summary.jitter_target_ms, Some(75.0));

    let (inputs, telemetry) = health_snapshot(&summary, Some(16.67), Some("video/H264"));
    let item = project_health_sample(
        &HealthSample {
            observed_at_unix_ms: 1_735_689_600_000,
            inputs,
            telemetry,
        },
        Some("dev-key-1".into()),
    );
    let body = serde_json::to_value(StatsRequest::native(vec![item])).unwrap();
    let posted = body["samples"][0]["metrics"].as_object().unwrap();
    assert_eq!(
        posted.get("playout_target_ms"),
        Some(&serde_json::json!(75.0))
    );

    // `?playout=0` is valid and posts 0.0; negative/null is ignored.
    let zero_metrics = browser_stats_metrics(&serde_json::json!({ "playoutTargetMs": 0.0 }));
    assert!(zero_metrics
        .iter()
        .any(|(name, value, _)| *name == MetricName::JitterTargetMs && *value == 0.0));
    let neg_metrics = browser_stats_metrics(&serde_json::json!({ "playoutTargetMs": -10.0 }));
    assert!(!neg_metrics
        .iter()
        .any(|(name, _, _)| *name == MetricName::JitterTargetMs));
}
