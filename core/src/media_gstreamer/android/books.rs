//! What a frame given to the surface closes, on the codec thread: the picture's size, and the session's
//! first frame.

use super::*;

#[derive(Default)]
pub(super) struct FrameBooks {
    shown: u64,
}

impl FrameBooks {
    /// A frame was given to the surface; `size` is the picture's.
    pub(super) fn shown(&mut self, shared: &TailShared, size: Option<(u32, u32)>) {
        self.shown += 1;
        if self.shown == 1 || self.shown.is_multiple_of(600) {
            crate::log_line!(
                "photon-mediacodec: frames given to the surface={}",
                self.shown
            );
        }
        if let Ok(mut latency) = shared.latency.lock() {
            if let Some((width, height)) = size {
                latency.on_decoded_frame(width, height);
            }
            // By submit time: nothing here knows when a frame was on the display.
            latency.on_presented_frame();
        }
        if !shared.first_frame.swap(true, Ordering::SeqCst) {
            first_frame(shared);
        }
    }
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
