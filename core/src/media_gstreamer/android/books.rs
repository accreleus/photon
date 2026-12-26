//! What each frame closes in the statistics, on the codec thread.
//!
//! The same books as `linux::FrameBooks` and the decoder's probes in `video::attach_video_branch`,
//! kept here once more because Android's decoder is outside the pipeline. #314 is to make one copy
//! for all.
//!
//! Three things are not told, since nothing here knows whether and when a frame was on the display: the
//! scanout series, so the playout controller has the submit cadence alone; glass-to-glass, so the
//! sender's capture times are not read either; and the frames that the surface skips because a newer one
//! came before the display's next refresh.

use super::*;
use crate::media_android::access_unit::Stamp;
use crate::media_android::books::{Cadence, Missed};
use crate::media_android::decode_loop::Dropped;
use crate::media_candidate::MeasurementSource::{CandidateInternal, PresentationAdapter};

#[derive(Default)]
pub(super) struct FrameBooks {
    decoded: u64,
    shown: u64,
    cadence: Cadence,
    missed: Missed,
}

impl FrameBooks {
    /// The codec gave out a frame; `stamp` is its unit's.
    pub(super) fn decoded(&mut self, shared: &TailShared, stamp: Option<Stamp>, now: Instant) {
        self.decoded += 1;
        let Some(telemetry) = &shared.telemetry else {
            return;
        };
        telemetry.metric(MetricName::FramesDecoded, CandidateInternal, 1.0);
        if let Some(stamp) = stamp {
            let took = now.saturating_duration_since(stamp.offered_at);
            telemetry.metric(MetricName::DecodeMs, CandidateInternal, ms(took));
        }
        if let (1, Some((codec, profile))) = (self.decoded, shared.stream.get()) {
            telemetry.event(CandidateEvent::DecodedCodec {
                mime_type: format!("video/{}", codec.label()),
                h264_profile: profile.clone(),
            });
        }
    }

    /// The frame that came out at `decoded_at` was given to the surface; `size` is the picture's.
    pub(super) fn shown(
        &mut self,
        shared: &TailShared,
        decoded_at: Instant,
        size: Option<(u32, u32)>,
    ) {
        let now = Instant::now();
        self.shown += 1;
        if self.shown == 1 || self.shown.is_multiple_of(600) {
            crate::log_line!(
                "photon-mediacodec: frames given to the surface={}, decoded={}",
                self.shown,
                self.decoded
            );
        }
        if let Ok(mut latency) = shared.latency.lock() {
            if let Some((width, height)) = size {
                latency.on_decoded_frame(width, height);
            }
            // By submit time: see the module docs.
            latency.on_presented_frame();
        }
        let interval = self.cadence.frame(now).map(ms);
        if let Some(interval) = interval {
            shared.present_health.record_submit_interval(interval);
        }
        if let Some(telemetry) = &shared.telemetry {
            if let Some(interval) = interval {
                telemetry.metric(
                    MetricName::PresentSubmitIntervalMs,
                    PresentationAdapter,
                    interval,
                );
            }
            let age = ms(now.saturating_duration_since(decoded_at));
            telemetry.metric(MetricName::FrameAgeMs, PresentationAdapter, age);
            // The codec draws on the surface itself.
            telemetry.metric(MetricName::FullFrameCpuCopies, PresentationAdapter, 0.0);
        }
        if !shared.first_frame.swap(true, Ordering::SeqCst) {
            first_frame(shared);
        }
    }

    /// The codec goes.
    pub(super) fn interrupted(&mut self) {
        self.cadence.interrupted();
    }

    /// The units dropped so far.
    pub(super) fn dropped(&mut self, shared: &TailShared, dropped: Dropped) {
        let more = self.missed.more(dropped);
        if let (1.., Some(telemetry)) = (more, &shared.telemetry) {
            let source = PresentationAdapter;
            telemetry.metric(MetricName::StaleFrameDrops, source, more as f64);
        }
    }
}

fn ms(time: Duration) -> f64 {
    time.as_secs_f64() * 1_000.0
}

/// The session's first frame: it plays.
fn first_frame(shared: &TailShared) {
    let telemetry = shared.telemetry.as_ref();
    complete_recovery(
        PeerConnectionId::Video,
        &shared.observer,
        telemetry,
        &shared.recovery,
    );
    shared
        .observer
        .on_conn_event(ConnEvent::Connected(PeerConnectionId::Video));
    shared.observer.on_conn_event(ConnEvent::FirstFrame);
    let measured = shared
        .latency
        .lock()
        .ok()
        .and_then(|latency| latency.first_frame_measurement());
    if let Some((first_frame_ms, source)) = measured {
        shared
            .observer
            .on_first_frame_measured(first_frame_ms, source);
    }
    if let Some(telemetry) = telemetry {
        telemetry.event(CandidateEvent::FirstFrame);
    }
}
