//! The client's discrete trace events: `POST /v1/sessions/{id}/trace/events` (`control-api.md`
//! §Session trace, ST-01; `TraceEventsRequest` in `openapi.yaml`).
//!
//! The periodic stats samples say where the stream sat; these say when something moved. The
//! client allow-list is five types, and this module produces each from what policy already sees:
//!
//! | type | when | payload |
//! |---|---|---|
//! | `webrtc.state_changed` | the video peer connection changed state (the engine's `PeerConnected`, `Interrupted`, `Recovered`, `RecoveryExhausted`, `Disconnected`, `Stopped`) | `kind: "connection"`, `from`, `to` (browser `RTCPeerConnectionState` names) |
//! | `client.freeze_detected` | the session's freeze total advanced | `gap_ms` (the window's longest present interval; omitted when the window held too few intervals to say), `is_hidden` |
//! | `client.visibility_changed` | the shell said the video went hidden or visible | `hidden` |
//! | `playout.changed` | the receive buffer's target moved by a millisecond or more | `from_ms`, `to_ms`, `reason` (`degrade` up, `recover` down) |
//! | `bench.window` | bench mode only: one aggregate per second ([`crate::bench`]) | free-form |
//!
//! Best-effort like the stats: queued (at most [`MAX_PENDING_TRACE_EVENTS`], oldest dropped
//! first), posted on the stats cadence in requests of at most [`MAX_TRACE_EVENTS_PER_REQUEST`]
//! events and [`MAX_TRACE_BODY_BYTES`], and a failure never reaches the session. The types are
//! the contract's own enum, so a type outside the allow-list cannot be built.

use std::collections::VecDeque;

use serde_json::{json, Map, Value};

use crate::api::generated::{
    TraceEventsRequest, TraceEventsRequestClient, TraceEventsRequestEventsItem,
    TraceEventsRequestEventsItemType as EventType,
};
use crate::media_candidate::{CandidateEvent, PeerConnection};
use crate::stream_health::StreamHealth;

/// The contract's per-request bound on events.
pub const MAX_TRACE_EVENTS_PER_REQUEST: usize = 64;
/// The contract's per-request bound on the body.
pub const MAX_TRACE_BODY_BYTES: usize = 32 * 1024;
/// How many events wait for a post before the oldest are dropped (the web client's bound).
pub const MAX_PENDING_TRACE_EVENTS: usize = 128;
/// The smallest move of the playout target that is an event.
const PLAYOUT_STEP_MS: f64 = 1.0;

/// One client trace event, on the wall clock.
#[derive(Debug, Clone, PartialEq)]
pub struct TraceEvent {
    pub ts_unix_ms: i64,
    pub kind: EventType,
    pub payload: Map<String, Value>,
}

impl TraceEvent {
    fn new(ts_unix_ms: i64, kind: EventType, payload: Value) -> Self {
        let payload = match payload {
            Value::Object(map) => map,
            _ => Map::new(),
        };
        TraceEvent {
            ts_unix_ms,
            kind,
            payload,
        }
    }

    /// `bench.window`: one bench aggregate ([`crate::bench::BenchWindow`]).
    pub fn bench_window(ts_unix_ms: i64, payload: Map<String, Value>) -> Self {
        TraceEvent {
            ts_unix_ms,
            kind: EventType::BenchWindow,
            payload,
        }
    }

    /// `transport.fallback` (`control-api.md` §Transport fallback, amendment 54): the client left
    /// WebTransport for WebRTC. Not in this build's generated enum yet, so it rides the
    /// round-tripping `Unknown` arm with the contract's own spelling.
    pub fn transport_fallback(ts_unix_ms: i64, reason: &str) -> Self {
        TraceEvent::new(
            ts_unix_ms,
            EventType::Unknown("transport.fallback".to_owned()),
            serde_json::json!({"from": "webtransport", "to": "webrtc", "reason": reason}),
        )
    }

    /// The wire item.
    pub fn to_wire(&self) -> TraceEventsRequestEventsItem {
        TraceEventsRequestEventsItem {
            payload: self.payload.clone(),
            ts_unix_ms: self.ts_unix_ms,
            type_: self.kind.clone(),
        }
    }
}

/// The events waiting for a post, bounded.
#[derive(Debug, Default)]
pub struct TraceQueue {
    pending: VecDeque<TraceEvent>,
    /// Events dropped because the queue was full, since it was made.
    pub dropped: u64,
}

impl TraceQueue {
    pub fn push(&mut self, event: TraceEvent) {
        self.pending.push_back(event);
        while self.pending.len() > MAX_PENDING_TRACE_EVENTS {
            self.pending.pop_front();
            self.dropped += 1;
        }
    }

    pub fn is_empty(&self) -> bool {
        self.pending.is_empty()
    }

    pub fn len(&self) -> usize {
        self.pending.len()
    }

    /// Everything queued, oldest first; the queue is left empty.
    pub fn take(&mut self) -> Vec<TraceEvent> {
        self.pending.drain(..).collect()
    }

    pub fn clear(&mut self) {
        self.pending.clear();
    }
}

/// `events` as native requests within the contract's bounds: at most
/// [`MAX_TRACE_EVENTS_PER_REQUEST`] events and [`MAX_TRACE_BODY_BYTES`] each. An event too large
/// for a request of its own is dropped (counted in the second value): a `bench.window` is the only
/// type that could grow, and it is far below the bound.
pub fn bounded_requests(events: &[TraceEvent]) -> (Vec<TraceEventsRequest>, usize) {
    let envelope = |events: Vec<TraceEventsRequestEventsItem>| TraceEventsRequest {
        client: Some(TraceEventsRequestClient::Native),
        events,
    };
    let overhead = serde_json::to_vec(&envelope(Vec::new()))
        .map(|body| body.len())
        .unwrap_or(0);
    let mut requests = Vec::new();
    let mut dropped = 0;
    let mut current: Vec<TraceEventsRequestEventsItem> = Vec::new();
    let mut size = overhead;
    for event in events {
        let item = event.to_wire();
        let item_size = serde_json::to_vec(&item)
            .map(|b| b.len())
            .unwrap_or(usize::MAX);
        // One for the comma between items.
        if overhead.saturating_add(item_size).saturating_add(1) > MAX_TRACE_BODY_BYTES {
            dropped += 1;
            continue;
        }
        if !current.is_empty()
            && (current.len() >= MAX_TRACE_EVENTS_PER_REQUEST
                || size + item_size + 1 > MAX_TRACE_BODY_BYTES)
        {
            requests.push(envelope(std::mem::take(&mut current)));
            size = overhead;
        }
        size += item_size + 1;
        current.push(item);
    }
    if !current.is_empty() {
        requests.push(envelope(current));
    }
    (requests, dropped)
}

/// The video peer connection's state, in `RTCPeerConnectionState`'s words.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ConnectionState {
    #[default]
    New,
    Connected,
    Disconnected,
    Failed,
    Closed,
}

impl ConnectionState {
    pub const fn as_str(self) -> &'static str {
        match self {
            ConnectionState::New => "new",
            ConnectionState::Connected => "connected",
            ConnectionState::Disconnected => "disconnected",
            ConnectionState::Failed => "failed",
            ConnectionState::Closed => "closed",
        }
    }
}

/// Turns what policy sees into trace events. One per session; pure (time comes in).
#[derive(Debug, Default)]
pub struct TraceDetector {
    connection: ConnectionState,
    /// The freeze total last seen (`None`: none seen yet this session).
    freeze_total: Option<u32>,
    /// The playout target last reported as an event, or first seen.
    playout_target_ms: Option<f64>,
    hidden: bool,
}

impl TraceDetector {
    /// Whether the shell last said the video is hidden.
    pub fn hidden(&self) -> bool {
        self.hidden
    }

    /// The video peer connection's state as last seen.
    pub fn connection(&self) -> ConnectionState {
        self.connection
    }

    /// An engine event: `webrtc.state_changed` when it moves the video peer connection.
    pub fn on_media_event(
        &mut self,
        now_unix_ms: i64,
        event: &CandidateEvent,
    ) -> Option<TraceEvent> {
        use ConnectionState::*;
        let video = |peer: &PeerConnection| *peer == PeerConnection::Video;
        let to = match event {
            CandidateEvent::PeerConnected { peer } if video(peer) => Connected,
            CandidateEvent::Recovered { peer } if video(peer) => Connected,
            CandidateEvent::Interrupted { peer } if video(peer) => Disconnected,
            CandidateEvent::RecoveryExhausted { peer, .. } if video(peer) => Failed,
            CandidateEvent::Disconnected => Failed,
            CandidateEvent::Reattached => New,
            CandidateEvent::Stopped => Closed,
            _ => return None,
        };
        let from = self.connection;
        if from == to {
            return None;
        }
        self.connection = to;
        Some(TraceEvent::new(
            now_unix_ms,
            EventType::WebrtcStateChanged,
            json!({"kind": "connection", "from": from.as_str(), "to": to.as_str()}),
        ))
    }

    /// The shell said the video went hidden or visible: `client.visibility_changed` on a change.
    pub fn on_hidden(&mut self, now_unix_ms: i64, hidden: bool) -> Option<TraceEvent> {
        if self.hidden == hidden {
            return None;
        }
        self.hidden = hidden;
        Some(TraceEvent::new(
            now_unix_ms,
            EventType::ClientVisibilityChanged,
            json!({ "hidden": hidden }),
        ))
    }

    /// A new stream-health window: `client.freeze_detected` when the freeze total advanced,
    /// `playout.changed` when the receive target moved.
    pub fn on_summary(&mut self, now_unix_ms: i64, summary: &StreamHealth) -> Vec<TraceEvent> {
        let mut out = Vec::new();
        if let Some(total) = summary.freeze_count {
            let advanced = match self.freeze_total {
                Some(previous) => total > previous,
                None => total > 0,
            };
            if advanced {
                let mut payload = Map::new();
                // The window's longest interval is the freeze's length; a window too short to
                // hold a cadence block says nothing, and a made-up length is worse than none.
                if let Some(gap) = summary.cadence.map(|cadence| cadence.max_ms) {
                    payload.insert("gap_ms".into(), json!(gap));
                }
                payload.insert("is_hidden".into(), json!(self.hidden));
                out.push(TraceEvent {
                    ts_unix_ms: now_unix_ms,
                    kind: EventType::ClientFreezeDetected,
                    payload,
                });
            }
            self.freeze_total = Some(total);
        }
        if let Some(target) = summary.jitter_target_ms.filter(|t| t.is_finite()) {
            match self.playout_target_ms {
                None => self.playout_target_ms = Some(target),
                Some(from) if (target - from).abs() >= PLAYOUT_STEP_MS => {
                    let reason = if target > from { "degrade" } else { "recover" };
                    out.push(TraceEvent::new(
                        now_unix_ms,
                        EventType::PlayoutChanged,
                        json!({"from_ms": from, "to_ms": target, "reason": reason}),
                    ));
                    self.playout_target_ms = Some(target);
                }
                Some(_) => {}
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stream_health::PresentCadence;

    fn names(events: &[TraceEvent]) -> Vec<String> {
        events.iter().map(|e| e.kind.to_string()).collect()
    }

    #[test]
    fn the_video_peer_walks_through_the_browser_state_names() {
        let mut d = TraceDetector::default();
        let video = PeerConnection::Video;
        let audio = PeerConnection::Audio;
        assert!(d
            .on_media_event(1, &CandidateEvent::PeerConnected { peer: audio })
            .is_none());
        let up = d
            .on_media_event(2, &CandidateEvent::PeerConnected { peer: video })
            .unwrap();
        assert_eq!(
            Value::Object(up.payload.clone()),
            json!({"kind": "connection", "from": "new", "to": "connected"})
        );
        assert_eq!(up.to_wire().type_.to_string(), "webrtc.state_changed");
        // Connected twice is not a change.
        assert!(d
            .on_media_event(3, &CandidateEvent::PeerConnected { peer: video })
            .is_none());
        let down = d
            .on_media_event(4, &CandidateEvent::Interrupted { peer: video })
            .unwrap();
        assert_eq!(down.payload["to"], json!("disconnected"));
        let back = d
            .on_media_event(5, &CandidateEvent::Recovered { peer: video })
            .unwrap();
        assert_eq!(back.payload["from"], json!("disconnected"));
        let closed = d.on_media_event(6, &CandidateEvent::Stopped).unwrap();
        assert_eq!(closed.payload["to"], json!("closed"));
    }

    #[test]
    fn a_freeze_is_reported_once_per_advance_with_its_length() {
        let mut d = TraceDetector::default();
        let mut window = StreamHealth {
            freeze_count: Some(0),
            ..StreamHealth::default()
        };
        assert!(d.on_summary(1, &window).is_empty());
        window.freeze_count = Some(1);
        window.cadence = Some(PresentCadence {
            n: 40,
            median_ms: 16.7,
            fps_median: 60.0,
            p95_ms: 18.0,
            sigma_ms: Some(30.0),
            max_ms: 240.0,
            beat_fraction: 0.0,
            long_frames: 1,
        });
        let events = d.on_summary(2, &window);
        assert_eq!(names(&events), vec!["client.freeze_detected"]);
        assert_eq!(
            Value::Object(events[0].payload.clone()),
            json!({"gap_ms": 240.0, "is_hidden": false})
        );
        assert!(d.on_summary(3, &window).is_empty(), "the same total again");
        // No cadence block: the length is omitted, never invented.
        window.freeze_count = Some(2);
        window.cadence = None;
        let events = d.on_summary(4, &window);
        assert_eq!(
            Value::Object(events[0].payload.clone()),
            json!({"is_hidden": false})
        );
    }

    #[test]
    fn the_playout_target_is_reported_when_it_moves() {
        let mut d = TraceDetector::default();
        let mut window = StreamHealth {
            jitter_target_ms: Some(40.0),
            ..StreamHealth::default()
        };
        assert!(
            d.on_summary(1, &window).is_empty(),
            "the first target is the baseline"
        );
        window.jitter_target_ms = Some(40.4);
        assert!(d.on_summary(2, &window).is_empty(), "under a millisecond");
        window.jitter_target_ms = Some(60.0);
        let up = d.on_summary(3, &window);
        assert_eq!(
            Value::Object(up[0].payload.clone()),
            json!({"from_ms": 40.0, "to_ms": 60.0, "reason": "degrade"})
        );
        window.jitter_target_ms = Some(45.0);
        assert_eq!(
            d.on_summary(4, &window)[0].payload["reason"],
            json!("recover")
        );
    }

    #[test]
    fn visibility_is_reported_on_a_change_only() {
        let mut d = TraceDetector::default();
        assert!(d.on_hidden(1, false).is_none());
        let hidden = d.on_hidden(2, true).unwrap();
        assert_eq!(hidden.payload["hidden"], json!(true));
        assert!(d.on_hidden(3, true).is_none());
        assert!(d.hidden());
    }

    #[test]
    fn the_queue_drops_the_oldest_past_its_bound() {
        let mut q = TraceQueue::default();
        for i in 0..(MAX_PENDING_TRACE_EVENTS as i64 + 5) {
            q.push(TraceEvent::new(
                i,
                EventType::ClientVisibilityChanged,
                json!({}),
            ));
        }
        assert_eq!(q.len(), MAX_PENDING_TRACE_EVENTS);
        assert_eq!(q.dropped, 5);
        assert_eq!(q.take()[0].ts_unix_ms, 5);
        assert!(q.is_empty());
    }

    #[test]
    fn requests_stay_within_the_contract_bounds() {
        let events: Vec<TraceEvent> = (0..150)
            .map(|i| {
                TraceEvent::new(
                    i,
                    EventType::ClientVisibilityChanged,
                    json!({"hidden": true}),
                )
            })
            .collect();
        let (requests, dropped) = bounded_requests(&events);
        assert_eq!(dropped, 0);
        assert_eq!(requests.len(), 3);
        for request in &requests {
            assert!(request.events.len() <= MAX_TRACE_EVENTS_PER_REQUEST);
            assert_eq!(request.client, Some(TraceEventsRequestClient::Native));
            let body = serde_json::to_vec(request).unwrap();
            assert!(body.len() <= MAX_TRACE_BODY_BYTES);
        }
        // Fat events split on the byte bound before the count bound.
        let big = "x".repeat(2_000);
        let events: Vec<TraceEvent> = (0..40)
            .map(|i| TraceEvent::bench_window(i, json!({"note": big}).as_object().unwrap().clone()))
            .collect();
        let (requests, _) = bounded_requests(&events);
        assert!(requests.len() >= 3);
        for request in &requests {
            assert!(serde_json::to_vec(request).unwrap().len() <= MAX_TRACE_BODY_BYTES);
        }
        // One event too large for any request is dropped, not sent.
        let huge = TraceEvent::bench_window(
            0,
            json!({"note": "y".repeat(40_000)})
                .as_object()
                .unwrap()
                .clone(),
        );
        let (requests, dropped) = bounded_requests(&[huge]);
        assert!(requests.is_empty());
        assert_eq!(dropped, 1);
    }

    #[test]
    fn the_wire_shape_matches_the_contract_example() {
        let event = TraceEvent::new(
            1_735_689_600_100,
            EventType::PlayoutChanged,
            json!({"from_ms": 100, "to_ms": 67, "reason": "degrade"}),
        );
        let (requests, _) = bounded_requests(&[event]);
        assert_eq!(
            serde_json::to_value(&requests[0]).unwrap(),
            json!({"client": "native", "events": [
                {"ts_unix_ms": 1_735_689_600_100_i64, "type": "playout.changed",
                 "payload": {"from_ms": 100, "to_ms": 67, "reason": "degrade"}}
            ]})
        );
    }
}
