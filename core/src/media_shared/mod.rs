//! Candidate-neutral presentation and observation adapters.
//!
//! [`latency`] and the session-observation types below are platform-neutral: every engine, on
//! every operating system, reports the same latency instrument and the same connection events.
//!
//! [`present`] and [`metal_render`] are the Apple presentation currency — a decoded frame on its
//! way to a `CAMetalLayer` — and are compiled only there. A platform that presents through a
//! GStreamer video sink (Linux's `gtk4paintablesink`) never produces one.

// The scanout half of the instrument — present cost, presented-frame cadence, on-screen scanout
// time, and the glass-to-glass number derived from it — is fed by `CAMetalDrawable.presentedTime`.
// `gtk4paintablesink` reports no presented-frame callback, so on Linux those observation points are
// compiled but never called. Declared once here rather than scattering a dozen `cfg`s through an
// instrument whose whole value is being one coherent record of a session.
#[cfg_attr(
    not(any(target_os = "macos", target_os = "ios", target_os = "tvos")),
    allow(dead_code)
)]
pub mod latency;
#[cfg(any(target_os = "macos", target_os = "ios", target_os = "tvos"))]
pub mod metal_render;
#[cfg(any(target_os = "macos", target_os = "ios", target_os = "tvos"))]
pub mod present;

use crate::signaling::PeerConnectionId;
use latency::LatencyReport;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConnEvent {
    Connected(PeerConnectionId),
    IceDrop(PeerConnectionId),
    IceRestored(PeerConnectionId),
    FullDrop,
    TakenOver,
    /// The engine's own task ended without ever producing a session — GStreamer/element init
    /// failed, pipeline construction failed, or the task panicked while building one. Carries the
    /// reason so the policy can show it (`missing element 'rtprtxsend'`, not just "media pipeline
    /// failed"): see `CandidateObserver::on_conn_event`'s `ConnEvent::Failed` arm.
    Failed(String),
    FirstFrame,
}

pub trait SessionObserver: Send + Sync {
    fn on_conn_event(&self, event: ConnEvent);
    fn on_ended(&self, report: Option<LatencyReport>);
    fn on_latency(&self, _report: LatencyReport) {}
    /// The first frame's time-to-first-frame, reported the moment that frame exists.
    ///
    /// [`Self::on_latency`] also carries `first_frame_ms`, but it arrives on the stats cadence —
    /// once a second — so a session that ends shortly after its first frame can decode one and
    /// report no measurement of it. That is not hypothetical: a 100-cycle soak on lab-host lost the
    /// sample on two cycles in a hundred, and four in an earlier run — each of which had
    /// demonstrably reached the first frame (accreleus/photon#153).
    ///
    /// Engines call this at the moment of the frame; the observer is responsible for making it
    /// idempotent with whatever the next latency report says.
    fn on_first_frame_measured(&self, _first_frame_ms: u64, _clock: latency::FirstFrameClock) {}
}
