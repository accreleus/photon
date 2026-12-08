//! One WebTransport media connection's rules, without the connection (`transport-webtransport.md`):
//! a sans-IO state machine for a client that owns its own I/O, the browser build first (its
//! `WebTransport` object lives on the page and hands every datagram and control-stream byte here).
//!
//! It is the logic of [`super::session`] (the native client's connection loop) with the
//! transport taken out: the caller feeds it what arrived ([`Machine::control_bytes`],
//! [`Machine::datagram`]) and the time ([`Machine::tick`]), and performs what it returns
//! ([`Output`]): control messages to write, datagrams to send, whole access units and audio
//! packets to decode, and how the connection ended. The timings are the session's: a 10 s
//! handshake, a ping every second, feedback every 50 ms, a frame held at most 1 s for a
//! `hello_ack` not seen yet, 5 s without media is a lost stream.
//!
//! Standard codecs only (H.264, HEVC, AV1): it never offers PyroWave, and a `hello_ack` naming it
//! is a protocol violation here.

use crate::timing::{Duration, Instant};
use std::collections::VecDeque;

use serde_json::{json, Value};

use super::audio::{AudioDeduper, AudioPacket};
use super::feedback::FeedbackRecorder;
use super::reassembly::{AccessUnit, AuCounters, AuEvent, Reassembler};
use super::wire::{
    after8, frame_control, input_datagram, parse_incoming, pkt_seq, AudioHeader, ControlReader,
    FecHeader, HelloAck, Incoming, VideoHeader, CH_AUDIO, CH_AUDIO_RED, CH_FEC, CH_VIDEO, WT_PROTO,
};

/// The handshake deadline: `hello` sent to `hello_ack` received.
pub const HANDSHAKE_DEADLINE: Duration = Duration::from_secs(10);
/// Ping cadence on the control stream.
pub const PING_INTERVAL: Duration = Duration::from_secs(1);
/// A frame whose `config_id` has no `hello_ack` is held this long at most.
pub const UNKNOWN_CONFIG_HOLD: Duration = Duration::from_secs(1);
/// No media datagram for this long: the stream is lost.
pub const SILENCE_LOST: Duration = Duration::from_secs(5);
/// Datagrams held for an unknown configuration, at most.
const MAX_HELD_DATAGRAMS: usize = 8192;
/// The round trip assumed until the first pong.
const INITIAL_RTT: Duration = Duration::from_millis(20);
/// The longest round trip a pong may report: a longer one is not a path this stream plays on.
const MAX_RTT: Duration = Duration::from_secs(5);

/// Why a connection ended, as the native session names it ([`Close::fallback_reason`] maps it
/// onto `control-api.md` §Transport fallback).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Close {
    /// The client closed it (`bye client_closed`).
    ClientClosed,
    /// `hello` was refused with this `error.code`.
    Refused {
        code: String,
        message: Option<String>,
    },
    /// The agent said `bye`.
    Bye {
        reason: String,
    },
    ConnectTimeout,
    /// A protocol violation by the agent; the caller closes with `4400`.
    Protocol(String),
    /// The stream went silent, or the connection died (the caller reports that one).
    Lost(String),
}

impl Close {
    /// The `transport.fallback` reason, or `None` when the client stops instead (the session
    /// ended, it was taken over, or the client closed it).
    pub fn fallback_reason(&self) -> Option<&'static str> {
        match self {
            Close::ClientClosed => None,
            Close::Refused { code, .. } => match code.as_str() {
                "session_ended" | "taken_over" => None,
                "auth_failed" => Some("auth_failed"),
                "unsupported_version" => Some("unsupported_version"),
                "takeover_rate_limited" => Some("takeover_rate_limited"),
                _ => Some("internal"),
            },
            Close::Bye { reason } => match reason.as_str() {
                "taken_over" | "session_ended" => None,
                _ => Some("stream_lost"),
            },
            Close::ConnectTimeout => Some("connect_timeout"),
            Close::Protocol(_) => Some("internal"),
            Close::Lost(_) => Some("stream_lost"),
        }
    }

    /// `session_not_ready`: the caller reconnects with the same token after 250 ms.
    pub fn retry_same_token(&self) -> bool {
        matches!(self, Close::Refused { code, .. } if code == "session_not_ready")
    }
}

/// Counters for the HUD and the stream's health.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Stats {
    pub datagrams: u64,
    pub bytes: u64,
    pub access_units: AuCounters,
    pub audio_packets: u64,
    pub audio_recovered_by_copy: u64,
    pub held_unknown_config: u64,
}

/// What the caller does.
#[derive(Debug, Clone, PartialEq)]
pub enum Output {
    /// Write these bytes (one framed control message) to the control stream.
    Control(Vec<u8>),
    /// Send this datagram.
    Datagram(Vec<u8>),
    /// A `hello_ack`: the first (the connection is up), or a new configuration.
    Configured(Box<HelloAck>),
    /// A whole access unit for the decoder.
    AccessUnit(AccessUnit),
    /// One Opus packet (de-duplicated; may be out of order).
    Audio(AudioPacket),
    /// A pong: the round trip, and the agent's wall clock (Unix ms) when it answered.
    Pong { rtt: Duration, agent_wall_ms: f64 },
    /// The connection is over; nothing more comes from this machine.
    Closed(Close),
}

/// The handshake, then the stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    /// `hello` sent at this time, no answer yet.
    Hello(Instant),
    Streaming,
    Closed,
}

/// One connection's state.
pub struct Machine {
    phase: Phase,
    origin: Instant,
    reader: ControlReader,
    config: Option<HelloAck>,
    video: Option<Reassembler>,
    held: VecDeque<(Instant, Vec<u8>)>,
    feedback: FeedbackRecorder,
    audio: AudioDeduper,
    stats: Stats,
    rtt: Duration,
    last_rx: Instant,
    next_ping: Instant,
    ping_id: u64,
    /// The newest ping a pong answered: an older or unasked-for pong is not a sample.
    ponged: u64,
}

impl Machine {
    /// A connection whose transport is up: returns it and the `hello` to write first.
    pub fn new(token: &str, session_id: &str, now: Instant) -> (Machine, Vec<u8>) {
        let hello = json!({
            "type": "hello", "wt_proto": WT_PROTO, "token": token, "session_id": session_id,
            "client": "browser", "fec": ["xor"], "audio_red": true,
        });
        let machine = Machine {
            phase: Phase::Hello(now),
            origin: now,
            reader: ControlReader::default(),
            config: None,
            video: None,
            held: VecDeque::new(),
            feedback: FeedbackRecorder::new(now),
            audio: AudioDeduper::default(),
            stats: Stats::default(),
            rtt: INITIAL_RTT,
            last_rx: now,
            next_ping: now,
            ping_id: 0,
            ponged: 0,
        };
        (machine, frame_control(&hello))
    }

    /// The configuration in force, once the connection is up.
    pub fn config(&self) -> Option<&HelloAck> {
        self.config.as_ref()
    }

    pub fn stats(&self) -> Stats {
        let mut stats = self.stats;
        if let Some(r) = &self.video {
            stats.access_units = r.counters;
        }
        stats.audio_recovered_by_copy = self.audio.recovered_by_copy;
        stats
    }

    /// The round trip, from the pongs.
    pub fn rtt(&self) -> Duration {
        self.rtt
    }

    pub fn is_closed(&self) -> bool {
        self.phase == Phase::Closed
    }

    fn ms(&self, t: Instant) -> f64 {
        t.duration_since(self.origin).as_secs_f64() * 1000.0
    }

    fn control(&self, message: &Value) -> Output {
        Output::Control(frame_control(message))
    }

    fn close(&mut self, close: Close, out: &mut Vec<Output>) {
        if self.phase != Phase::Closed {
            self.phase = Phase::Closed;
            out.push(Output::Closed(close));
        }
    }

    /// Bytes read from the control stream.
    pub fn control_bytes(&mut self, bytes: &[u8], now: Instant) -> Vec<Output> {
        let mut out = Vec::new();
        if self.phase == Phase::Closed {
            return out;
        }
        self.reader.push(bytes);
        loop {
            match self.reader.next_message() {
                Ok(Some(message)) => {
                    self.handle_control(&message, now, &mut out);
                    if self.phase == Phase::Closed {
                        break;
                    }
                }
                Ok(None) => break,
                Err(e) => {
                    self.close(Close::Protocol(e.to_string()), &mut out);
                    break;
                }
            }
        }
        out
    }

    /// The control stream ended, or the connection closed, with this reason.
    pub fn transport_closed(&mut self, why: &str) -> Vec<Output> {
        let mut out = Vec::new();
        self.close(Close::Lost(why.to_owned()), &mut out);
        out
    }

    /// One datagram, as it was read from the connection.
    pub fn datagram(&mut self, d: &[u8], now: Instant) -> Vec<Output> {
        let mut out = Vec::new();
        // Nothing is sent before hello_ack (§Before hello); a datagram that overtook it is held
        // like any frame of an unknown configuration.
        match self.phase {
            Phase::Closed => return out,
            // The agent sends nothing before hello_ack (§Before hello); a video datagram that
            // overtook it is held like any frame of a configuration not seen yet, the rest
            // dropped. None of it is reported in feedback.
            Phase::Hello(_) => {
                if d.first() == Some(&CH_VIDEO) {
                    self.video_datagram(d, now, &mut out);
                }
                return out;
            }
            Phase::Streaming => {}
        }
        self.stats.datagrams += 1;
        self.stats.bytes += d.len() as u64;
        self.last_rx = now;
        if let Some(seq) = pkt_seq(d) {
            self.feedback.record(seq, d.len(), now);
        }
        match d.first() {
            Some(&CH_VIDEO) => self.video_datagram(d, now, &mut out),
            Some(&(CH_AUDIO | CH_AUDIO_RED)) => {
                if let Some((h, opus)) = AudioHeader::parse(d) {
                    if let Some(p) = self.audio.accept(&h, opus) {
                        self.stats.audio_packets += 1;
                        out.push(Output::Audio(p));
                    }
                }
            }
            Some(&CH_FEC) => {
                if let (Some((h, payload)), Some(r)) = (FecHeader::parse(d), self.video.as_mut()) {
                    let evs = r.push_fec(&h, payload, now);
                    deliver(r, evs, &mut out);
                }
            }
            // The probe byte (0x00) and unknown channels are dropped.
            _ => {}
        }
        out
    }

    /// Input: a press or release on the control stream (`reliable`), continuous input as a
    /// `0x03` datagram (§Input on the control stream). Nothing before the connection is up.
    pub fn input(&mut self, event: Value, reliable: bool) -> Vec<Output> {
        if self.phase != Phase::Streaming {
            return Vec::new();
        }
        vec![if reliable {
            self.control(&json!({"type": "input", "event": event}))
        } else {
            Output::Datagram(input_datagram(&event))
        }]
    }

    /// Ask for a keyframe (the decoder failed, or cannot use what it has).
    pub fn keyframe_request(&mut self, reason: &'static str) -> Vec<Output> {
        let mut out = Vec::new();
        if self.phase != Phase::Streaming {
            return out;
        }
        let decoded = self.video.as_ref().and_then(Reassembler::decoded);
        messages(vec![AuEvent::KeyframeRequest { reason }], decoded, &mut out);
        out
    }

    /// The decoder was reset or failed: `decoded` no longer holds (§Feedback).
    pub fn decoder_reset(&mut self) {
        if let Some(r) = self.video.as_mut() {
            r.decoder_reset();
        }
    }

    /// Close it: the `bye` to write; the caller then closes the connection (close code 0).
    pub fn bye(&mut self) -> Vec<Output> {
        let mut out = Vec::new();
        if self.phase == Phase::Streaming {
            out.push(self.control(&json!({"type": "bye", "reason": "client_closed"})));
        }
        self.close(Close::ClientClosed, &mut out);
        out
    }

    /// The timers: the handshake deadline, silence, reassembly deadlines, ping, feedback.
    /// Called every few milliseconds.
    pub fn tick(&mut self, now: Instant) -> Vec<Output> {
        let mut out = Vec::new();
        match self.phase {
            Phase::Closed => return out,
            Phase::Hello(sent) => {
                if now.duration_since(sent) >= HANDSHAKE_DEADLINE {
                    self.close(Close::ConnectTimeout, &mut out);
                }
                return out;
            }
            Phase::Streaming => {}
        }
        if now.duration_since(self.last_rx) >= SILENCE_LOST {
            self.close(Close::Lost("no media for 5 s".into()), &mut out);
            return out;
        }
        let decoded = match self.video.as_mut() {
            Some(r) => {
                r.set_rtt(self.rtt);
                let evs = r.tick(now);
                deliver(r, evs, &mut out);
                r.decoded()
            }
            None => None,
        };
        // Frames held past 1 s for a hello_ack that never came are dropped; the stream then
        // needs a keyframe (§Hello ack).
        let before = self.held.len();
        self.held
            .retain(|(t, _)| now.duration_since(*t) < UNKNOWN_CONFIG_HOLD);
        if self.held.len() < before && self.video.is_some() {
            messages(
                vec![AuEvent::KeyframeRequest {
                    reason: "decode_error",
                }],
                decoded,
                &mut out,
            );
        }
        if let Some(message) = self.feedback.build(now, decoded) {
            out.push(self.control(&message));
        }
        if now >= self.next_ping {
            self.next_ping = now + PING_INTERVAL;
            self.ping_id += 1;
            let ping = json!({"type": "ping", "id": self.ping_id, "tc": self.ms(now)});
            out.push(self.control(&ping));
        }
        out
    }

    fn configure(&mut self, ack: &HelloAck) -> Result<(), Close> {
        if ack.is_pyrowave() {
            return Err(Close::Protocol("PyroWave was not offered".into()));
        }
        if ack.wt_proto > WT_PROTO {
            return Err(Close::Protocol(format!(
                "wt_proto {} is higher than offered",
                ack.wt_proto
            )));
        }
        let same = self
            .config
            .as_ref()
            .is_some_and(|c| c.config_id == ack.config_id && c.video == ack.video);
        if !same {
            let mut r = Reassembler::default();
            r.set_rtt(self.rtt);
            self.video = Some(r);
        }
        self.config = Some(ack.clone());
        Ok(())
    }

    fn handle_control(&mut self, message: &Value, now: Instant, out: &mut Vec<Output>) {
        let incoming = match parse_incoming(message) {
            Ok(incoming) => incoming,
            Err(e) => return self.close(Close::Protocol(e.to_string()), out),
        };
        if let Phase::Hello(_) = self.phase {
            match incoming {
                Incoming::HelloAck(ack) if ack.wt_proto < WT_PROTO => {
                    // §Version: an answer this client cannot use: `bye`, then fall back.
                    let bye = json!({"type": "bye", "reason": "client_closed"});
                    out.push(self.control(&bye));
                    let message = Some(format!("wt_proto {}", ack.wt_proto));
                    self.close(
                        Close::Refused {
                            code: "unsupported_version".into(),
                            message,
                        },
                        out,
                    );
                }
                Incoming::HelloAck(ack) => {
                    if let Err(close) = self.configure(&ack) {
                        return self.close(close, out);
                    }
                    self.phase = Phase::Streaming;
                    self.last_rx = now;
                    out.push(Output::Configured(ack));
                    self.release_held(now, out);
                    if let Some(r) = self.video.as_mut() {
                        let evs = r.startup(now);
                        let decoded = r.decoded();
                        messages(evs, decoded, out);
                    }
                }
                Incoming::Error { code, message } => {
                    self.close(Close::Refused { code, message }, out)
                }
                Incoming::Bye { reason } => self.close(Close::Bye { reason }, out),
                // Nothing else is sent before hello_ack; ignore anything that is.
                _ => {}
            }
            return;
        }
        match incoming {
            Incoming::HelloAck(ack) => {
                if let Err(close) = self.configure(&ack) {
                    return self.close(close, out);
                }
                out.push(Output::Configured(ack));
                self.release_held(now, out);
                if let Some(r) = self.video.as_mut() {
                    let evs = r.startup(now);
                    let decoded = r.decoded();
                    messages(evs, decoded, out);
                }
            }
            Incoming::Error { code, message } => self.close(Close::Refused { code, message }, out),
            Incoming::Bye { reason } => self.close(Close::Bye { reason }, out),
            Incoming::Ping { id, ts, tw } => {
                let pong =
                    json!({"type": "pong", "id": id, "ts": ts, "tw": tw, "tc": self.ms(now)});
                out.push(self.control(&pong));
            }
            Incoming::Pong { id, tc, tw, .. } => {
                // A pong to a ping this machine sent, newer than the last one answered; `tc` is
                // the agent's echo of ours, and an absurd one is dropped, not trusted.
                if id == 0 || id > self.ping_id || id <= self.ponged {
                    return;
                }
                let rtt_ms = self.ms(now) - tc;
                let Ok(rtt) = Duration::try_from_secs_f64(rtt_ms.max(0.0) / 1000.0) else {
                    return;
                };
                if rtt > MAX_RTT {
                    return;
                }
                self.ponged = id;
                {
                    // As the web client smooths it: a spike at most doubles, a dip averages in.
                    let sample = rtt.max(Duration::from_millis(1));
                    self.rtt = if sample > self.rtt {
                        sample.min(self.rtt.saturating_mul(2))
                    } else {
                        (self.rtt.saturating_mul(7) + sample) / 8
                    }
                    .min(MAX_RTT);
                    out.push(Output::Pong {
                        rtt,
                        agent_wall_ms: tw,
                    });
                }
            }
            Incoming::NackMiss { frame_seq, .. } => {
                if let Some(r) = self.video.as_mut() {
                    let evs = r.nack_miss(frame_seq, now);
                    deliver(r, evs, out);
                }
            }
            Incoming::Unknown(_) => {}
        }
    }

    /// Frames that overtook a `hello_ack` are decoded under it now; later configurations' stay
    /// held, within their second.
    fn release_held(&mut self, now: Instant, out: &mut Vec<Output>) {
        let Some(id) = self.config.as_ref().map(|c| c.config_id) else {
            return;
        };
        let held: Vec<_> = std::mem::take(&mut self.held).into_iter().collect();
        for (t, d) in held {
            if d.get(6) == Some(&id) {
                self.video_datagram(&d, now, out);
            } else if d.get(6).is_some_and(|&c| after8(c, id))
                && now.duration_since(t) < UNKNOWN_CONFIG_HOLD
            {
                self.held.push_back((t, d));
            }
        }
    }

    fn video_datagram(&mut self, d: &[u8], now: Instant, out: &mut Vec<Output>) {
        let Some((h, payload)) = VideoHeader::parse(d) else {
            return;
        };
        let current = self.config.as_ref().map(|c| c.config_id);
        if current != Some(h.config_id) {
            let newer = current.is_none_or(|c| after8(h.config_id, c));
            if newer && self.held.len() < MAX_HELD_DATAGRAMS {
                self.held.push_back((now, d.to_vec()));
                self.stats.held_unknown_config += 1;
            }
            return; // an older configuration's frame is dropped
        }
        if let Some(r) = self.video.as_mut() {
            let evs = r.push_fragment(&h, payload, now);
            deliver(r, evs, out);
        }
    }
}

/// Reassembly's events: whole units to the caller, NACKs and keyframe requests as messages.
fn deliver(r: &mut Reassembler, evs: Vec<AuEvent>, out: &mut Vec<Output>) {
    let decoded = r.decoded();
    messages(evs, decoded, out);
}

fn messages(events: Vec<AuEvent>, decoded: Option<u16>, out: &mut Vec<Output>) {
    for e in events {
        match e {
            AuEvent::Decode(au) => out.push(Output::AccessUnit(au)),
            AuEvent::Nack { frame_seq, frags } => {
                out.push(Output::Control(frame_control(&json!({
                    "type": "nack", "frame_seq": frame_seq,
                    "frags": frags.iter().map(|(a, b)| json!([a, b])).collect::<Vec<_>>(),
                }))))
            }
            AuEvent::KeyframeRequest { reason } => {
                let mut m = json!({"type": "keyframe_request", "reason": reason});
                if let Some(d) = decoded {
                    m["decoded"] = json!(d);
                }
                out.push(Output::Control(frame_control(&m)));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::wire::FLAG_KEYFRAME;
    use super::*;

    fn read_control(bytes: &[u8]) -> Vec<Value> {
        let mut reader = ControlReader::default();
        reader.push(bytes);
        let mut out = Vec::new();
        while let Ok(Some(v)) = reader.next_message() {
            out.push(v);
        }
        out
    }

    fn controls(out: &[Output]) -> Vec<Value> {
        out.iter()
            .filter_map(|o| match o {
                Output::Control(b) => Some(read_control(b)),
                _ => None,
            })
            .flatten()
            .collect()
    }

    fn ack(config_id: u8) -> Vec<u8> {
        frame_control(&json!({
            "type": "hello_ack", "wt_proto": 1, "config_id": config_id,
            "video": {"codec": "h264", "description_b64": "AWQAKv/hAAA=", "width": 1920,
                      "height": 1080, "fps": 60},
            "audio": {"codec": "opus", "channels": 2, "sample_rate": 48000, "ptime_ms": 10},
            "fec": "xor", "retransmit_window_ms": 250,
        }))
    }

    fn video(pkt: u32, config_id: u8, frame_seq: u16, frag: u16, count: u16, key: bool) -> Vec<u8> {
        let h = VideoHeader {
            pkt_seq: pkt,
            flags: if key { FLAG_KEYFRAME } else { 0 },
            config_id,
            frame_seq,
            frag_index: frag,
            frag_count: count,
            ts_90khz: u32::from(frame_seq) * 1500,
            capture_us: 1,
        };
        let mut d = Vec::new();
        h.write(&mut d);
        d.extend([frame_seq as u8; 100]);
        d
    }

    fn up(now: Instant) -> Machine {
        let (mut m, _) = Machine::new("tok", "sess", now);
        let out = m.control_bytes(&ack(0), now);
        assert!(matches!(out.first(), Some(Output::Configured(_))));
        m
    }

    #[test]
    fn hello_is_framed_and_names_the_browser() {
        let (_, hello) = Machine::new("tok", "sess", Instant::now());
        let v = &read_control(&hello)[0];
        assert_eq!(v["type"], "hello");
        assert_eq!(v["client"], "browser");
        assert_eq!(v["token"], "tok");
        assert_eq!(v["fec"], json!(["xor"]));
        assert_eq!(v["audio_red"], true);
        assert!(v.get("pyrowave").is_none());
    }

    #[test]
    fn hello_ack_starts_the_stream_and_asks_for_a_keyframe() {
        let now = Instant::now();
        let (mut m, _) = Machine::new("tok", "sess", now);
        let out = m.control_bytes(&ack(0), now);
        assert!(matches!(out[0], Output::Configured(_)));
        let sent = controls(&out);
        assert!(
            sent.iter()
                .any(|v| v["type"] == "keyframe_request" && v["reason"] == "startup"),
            "{sent:?}"
        );
    }

    #[test]
    fn a_refusal_closes_with_its_fallback_reason() {
        let now = Instant::now();
        let (mut m, _) = Machine::new("tok", "sess", now);
        let out = m.control_bytes(
            &frame_control(&json!({"type": "error", "code": "auth_failed"})),
            now,
        );
        let Some(Output::Closed(close)) = out.last() else {
            panic!("{out:?}")
        };
        assert_eq!(close.fallback_reason(), Some("auth_failed"));
        let (mut m, _) = Machine::new("tok", "sess", now);
        let out = m.control_bytes(
            &frame_control(&json!({"type": "error", "code": "session_not_ready"})),
            now,
        );
        let Some(Output::Closed(close)) = out.last() else {
            panic!("{out:?}")
        };
        assert!(close.retry_same_token());
        assert!(m.tick(now + Duration::from_secs(20)).is_empty(), "closed");
    }

    #[test]
    fn no_hello_ack_in_10_s_is_a_connect_timeout() {
        let now = Instant::now();
        let (mut m, _) = Machine::new("tok", "sess", now);
        assert!(m.tick(now + Duration::from_secs(9)).is_empty());
        let out = m.tick(now + HANDSHAKE_DEADLINE);
        assert_eq!(out, vec![Output::Closed(Close::ConnectTimeout)]);
    }

    #[test]
    fn a_whole_keyframe_comes_out_as_one_access_unit() {
        let now = Instant::now();
        let mut m = up(now);
        let mut units = Vec::new();
        for frag in 0..3 {
            for o in m.datagram(&video(10 + u32::from(frag), 0, 1, frag, 3, true), now) {
                if let Output::AccessUnit(au) = o {
                    units.push(au);
                }
            }
        }
        assert_eq!(units.len(), 1);
        assert!(units[0].keyframe);
        assert_eq!(units[0].data.len(), 300);
    }

    #[test]
    fn a_frame_that_overtook_its_hello_ack_is_decoded_under_it() {
        let now = Instant::now();
        let (mut m, _) = Machine::new("tok", "sess", now);
        assert!(m
            .datagram(&video(1, 0, 1, 0, 1, true), now)
            .iter()
            .all(|o| !matches!(o, Output::AccessUnit(_))));
        let out = m.control_bytes(&ack(0), now);
        assert!(
            out.iter().any(|o| matches!(o, Output::AccessUnit(_))),
            "{out:?}"
        );
    }

    #[test]
    fn a_gap_is_nacked() {
        let now = Instant::now();
        let mut m = up(now);
        m.datagram(&video(10, 0, 1, 0, 3, true), now);
        let out = m.datagram(&video(12, 0, 1, 2, 3, true), now);
        let mut sent = controls(&out);
        sent.extend(controls(&m.tick(now + Duration::from_millis(20))));
        let nack = sent.iter().find(|v| v["type"] == "nack").expect("a nack");
        assert_eq!(nack["frame_seq"], 1);
        assert_eq!(nack["frags"], json!([[1, 1]]));
    }

    #[test]
    fn audio_copies_are_taken_once() {
        let now = Instant::now();
        let mut m = up(now);
        let audio = |pkt: u32, channel: u8| {
            let mut d = vec![channel];
            d.extend(pkt.to_le_bytes());
            d.extend(7u16.to_le_bytes());
            d.extend(480u32.to_le_bytes());
            d.extend(5u64.to_le_bytes());
            d.extend([1, 2, 3]);
            d
        };
        let first = m.datagram(&audio(20, CH_AUDIO), now);
        assert!(
            matches!(&first[..], [Output::Audio(p)] if p.packet_seq == 7 && p.opus == [1, 2, 3])
        );
        assert!(m.datagram(&audio(21, CH_AUDIO_RED), now).is_empty());
    }

    #[test]
    fn pings_feedback_and_pongs() {
        let now = Instant::now();
        let mut m = up(now);
        m.datagram(&video(10, 0, 1, 0, 1, true), now);
        let later = now + Duration::from_millis(60);
        let sent = controls(&m.tick(later));
        assert!(sent.iter().any(|v| v["type"] == "ping"), "{sent:?}");
        assert!(sent.iter().any(|v| v["type"] == "feedback"), "{sent:?}");
        let tc = sent.iter().find(|v| v["type"] == "ping").unwrap()["tc"]
            .as_f64()
            .unwrap();
        let out = m.control_bytes(
            &frame_control(&json!({"type": "pong", "id": 1, "tc": tc, "ts": 1.0, "tw": 1.7e12})),
            later + Duration::from_millis(8),
        );
        assert!(matches!(&out[..], [Output::Pong { rtt, .. }] if rtt.as_millis() == 8));
        let out = m.control_bytes(
            &frame_control(&json!({"type": "ping", "id": 4, "ts": 2.0, "tw": 1.7e12})),
            later,
        );
        assert_eq!(controls(&out)[0]["type"], "pong");
    }

    #[test]
    fn five_silent_seconds_lose_the_stream_and_bye_closes_it() {
        let now = Instant::now();
        let mut m = up(now);
        let out = m.tick(now + SILENCE_LOST);
        assert!(matches!(out.last(), Some(Output::Closed(Close::Lost(_)))));
        let mut m = up(now);
        let out = m.bye();
        assert_eq!(controls(&out)[0]["reason"], "client_closed");
        assert_eq!(out.last(), Some(&Output::Closed(Close::ClientClosed)));
        assert!(m.datagram(&video(10, 0, 1, 0, 1, true), now).is_empty());
    }

    #[test]
    fn input_goes_reliable_on_the_stream_or_as_a_datagram() {
        let now = Instant::now();
        let (mut before, _) = Machine::new("tok", "sess", now);
        assert!(
            before.input(json!({"t": "k"}), true).is_empty(),
            "not before hello_ack"
        );
        let mut m = up(now);
        let out = m.input(json!({"t": "k", "code": 30, "pressed": true}), true);
        assert_eq!(controls(&out)[0]["type"], "input");
        let out = m.input(json!({"t": "mm", "dx": 1, "dy": 2}), false);
        assert!(matches!(&out[..], [Output::Datagram(d)] if d[0] == 0x03));
    }

    #[test]
    fn pyrowave_is_refused_here() {
        let now = Instant::now();
        let (mut m, _) = Machine::new("tok", "sess", now);
        let out = m.control_bytes(
            &frame_control(&json!({
                "type": "hello_ack", "wt_proto": 1, "config_id": 0,
                "video": {"codec": "pyrowave", "width": 64, "height": 64, "fps": 60},
            })),
            now,
        );
        assert!(matches!(
            out.last(),
            Some(Output::Closed(Close::Protocol(_)))
        ));
    }

    #[test]
    fn absurd_unasked_and_stale_pongs_are_not_samples() {
        let now = Instant::now();
        let mut m = up(now);
        m.tick(now); // ping 1
        let pong = |id: u64, tc: f64| {
            frame_control(&json!({"type": "pong", "id": id, "tc": tc, "ts": 0.0, "tw": 0.0}))
        };
        for _ in 0..100 {
            assert!(m.control_bytes(&pong(1, -1e22), now).is_empty());
        }
        assert!(m.control_bytes(&pong(7, 0.0), now).is_empty(), "never sent");
        assert_eq!(m.rtt(), INITIAL_RTT);
        let at = now + Duration::from_millis(30);
        assert_eq!(m.control_bytes(&pong(1, 0.0), at).len(), 1);
        assert!(
            m.control_bytes(&pong(1, 0.0), at).is_empty(),
            "answered already"
        );
    }

    #[test]
    fn a_lower_wt_proto_says_bye_and_falls_back() {
        let now = Instant::now();
        let (mut m, _) = Machine::new("tok", "sess", now);
        let out = m.control_bytes(
            &frame_control(&json!({
                "type": "hello_ack", "wt_proto": 0, "config_id": 0,
                "video": {"codec": "h264", "width": 64, "height": 64, "fps": 60},
            })),
            now,
        );
        assert_eq!(controls(&out)[0]["type"], "bye");
        let Some(Output::Closed(close)) = out.last() else {
            panic!("{out:?}")
        };
        assert_eq!(close.fallback_reason(), Some("unsupported_version"));
    }

    #[test]
    fn before_hello_ack_only_video_is_held() {
        let now = Instant::now();
        let (mut m, _) = Machine::new("tok", "sess", now);
        let mut audio = vec![CH_AUDIO];
        audio.extend([0u8; 18]);
        audio.extend([1, 2]);
        assert!(m.datagram(&audio, now).is_empty());
        assert!(
            m.tick(now + Duration::from_millis(60)).is_empty(),
            "no feedback, no ping"
        );
        assert_eq!(m.stats().datagrams, 0);
    }

    #[test]
    fn garbage_never_panics_and_a_closed_machine_is_silent() {
        let now = Instant::now();
        let mut m = up(now);
        for d in [
            &[][..],
            &[CH_VIDEO][..],
            &[CH_AUDIO, 1, 2][..],
            &[CH_FEC; 9][..],
            &[0x00][..],
        ] {
            m.datagram(d, now);
        }
        let mut bad = (70_000u32).to_le_bytes().to_vec();
        bad.extend([b'{'; 8]);
        let out = m.control_bytes(&bad, now);
        assert!(matches!(
            out.last(),
            Some(Output::Closed(Close::Protocol(_)))
        ));
        assert!(m.control_bytes(&ack(1), now).is_empty());
        assert!(m.input(json!({"t": "k"}), true).is_empty());
        assert!(m.keyframe_request("loss").is_empty());
        assert!(m.transport_closed("gone").is_empty());
        assert!(m.bye().is_empty());
    }

    #[test]
    fn a_frame_held_past_a_second_asks_for_a_keyframe() {
        let now = Instant::now();
        let mut m = up(now);
        // config 1 has no hello_ack yet: held.
        m.datagram(&video(10, 1, 1, 0, 1, true), now);
        let sent = controls(&m.tick(now + UNKNOWN_CONFIG_HOLD));
        assert!(
            sent.iter()
                .any(|v| v["type"] == "keyframe_request" && v["reason"] == "decode_error"),
            "{sent:?}"
        );
    }
}
