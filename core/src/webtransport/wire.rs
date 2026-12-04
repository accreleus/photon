//! The WebTransport wire format (`protocol/transport-webtransport.md`, `wt_proto` 1, and
//! `codec-pyrowave.md` §Video datagrams): control-stream framing and messages, and the binary
//! datagram headers. Pure: bytes in, values out, every length checked.

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The `wt_proto` this client speaks.
pub const WT_PROTO: u32 = 1;
/// §Channels: no control message is longer than this.
pub const MAX_CONTROL_MESSAGE: usize = 64 * 1024;

pub const CH_PROBE: u8 = 0x00;
pub const CH_VIDEO: u8 = 0x01;
pub const CH_AUDIO: u8 = 0x02;
pub const CH_INPUT: u8 = 0x03;
pub const CH_FEC: u8 = 0x04;
pub const CH_MIC: u8 = 0x05;
pub const CH_AUDIO_RED: u8 = 0x06;

pub const VIDEO_HEADER: usize = 25;
pub const AUDIO_HEADER: usize = 19;
pub const FEC_HEADER: usize = 14;
pub const PYROWAVE_HEADER: usize = 12;

pub const FLAG_KEYFRAME: u8 = 1;
pub const FLAG_DISCARDABLE: u8 = 2;
pub const FLAG_RETRANSMIT: u8 = 4;
pub const FLAG_RECOVERY: u8 = 8;

/// `a` is after `b` in 16-bit serial-number arithmetic (§Channels, "Wrap-around").
pub fn after16(a: u16, b: u16) -> bool {
    let d = a.wrapping_sub(b);
    d != 0 && d < 0x8000
}

/// `a` is after `b` in 32-bit serial-number arithmetic.
pub fn after32(a: u32, b: u32) -> bool {
    let d = a.wrapping_sub(b);
    d != 0 && d < 0x8000_0000
}

/// `a` is after `b` in 8-bit serial-number arithmetic (`config_id`).
pub fn after8(a: u8, b: u8) -> bool {
    let d = a.wrapping_sub(b);
    d != 0 && d < 0x80
}

fn u16_at(b: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([b[at], b[at + 1]])
}
fn u32_at(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}
fn u64_at(b: &[u8], at: usize) -> u64 {
    let mut a = [0u8; 8];
    a.copy_from_slice(&b[at..at + 8]);
    u64::from_le_bytes(a)
}

// ---------------------------------------------------------------------------------------------
// Control stream

/// Frames one control message: a u32 little-endian length, then the JSON.
pub fn frame_control(message: &Value) -> Vec<u8> {
    let json = serde_json::to_vec(message).expect("a JSON value serialises");
    let mut out = Vec::with_capacity(4 + json.len());
    out.extend((json.len() as u32).to_le_bytes());
    out.extend(json);
    out
}

/// Accumulates control-stream bytes and yields whole messages.
#[derive(Debug, Default)]
pub struct ControlReader {
    buf: Vec<u8>,
}

/// A control message that broke §Channels: the connection closes with `4400`.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ControlError {
    #[error("a control message of {0} bytes is over 64 KiB")]
    TooLong(usize),
    #[error("a control message is not a JSON object: {0}")]
    Malformed(String),
}

impl ControlReader {
    pub fn push(&mut self, bytes: &[u8]) {
        self.buf.extend_from_slice(bytes);
    }

    /// The next whole message, if one has arrived.
    pub fn next_message(&mut self) -> Result<Option<Value>, ControlError> {
        if self.buf.len() < 4 {
            return Ok(None);
        }
        let len = u32_at(&self.buf, 0) as usize;
        if len > MAX_CONTROL_MESSAGE {
            return Err(ControlError::TooLong(len));
        }
        if self.buf.len() < 4 + len {
            return Ok(None);
        }
        let value: Value = serde_json::from_slice(&self.buf[4..4 + len])
            .map_err(|e| ControlError::Malformed(e.to_string()))?;
        self.buf.drain(..4 + len);
        if !value.is_object() {
            return Err(ControlError::Malformed("not an object".into()));
        }
        Ok(Some(value))
    }
}

/// `hello_ack.video` (§Hello ack, `codec-pyrowave.md` §hello_ack).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VideoConfig {
    pub codec: String,
    #[serde(default)]
    pub description_b64: Option<String>,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    #[serde(default)]
    pub color_space: Option<ColorSpace>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ColorSpace {
    pub primaries: String,
    pub transfer: String,
    pub matrix: String,
    pub full_range: bool,
}

/// `hello_ack.audio` / `.mic`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AudioConfig {
    pub codec: String,
    pub channels: u32,
    pub sample_rate: u32,
    pub ptime_ms: u32,
    #[serde(default)]
    pub redundancy: Option<u32>,
}

/// `hello_ack`, the whole message (a re-sent one repeats every field).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HelloAck {
    pub wt_proto: u32,
    pub config_id: u8,
    pub video: VideoConfig,
    #[serde(default)]
    pub audio: Option<AudioConfig>,
    #[serde(default)]
    pub mic: Option<AudioConfig>,
    #[serde(default)]
    pub fec: Option<String>,
    #[serde(default)]
    pub retransmit_window_ms: Option<u32>,
    /// `codec-pyrowave.md`: why the codec differs from the previous configuration's, or why a
    /// wanted PyroWave did not start.
    #[serde(default)]
    pub codec_switch_reason: Option<String>,
}

impl HelloAck {
    pub fn is_pyrowave(&self) -> bool {
        self.video.codec == "pyrowave"
    }
}

/// What the client says in `hello`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hello {
    pub token: String,
    pub session_id: String,
    pub fec: bool,
    pub audio_red: bool,
    pub pyrowave: bool,
}

impl Hello {
    pub fn to_json(&self) -> Value {
        let mut v = serde_json::json!({
            "type": "hello", "wt_proto": WT_PROTO, "token": self.token,
            "session_id": self.session_id, "client": "native",
            "fec": if self.fec { vec!["xor"] } else { vec![] },
        });
        if self.audio_red {
            v["audio_red"] = Value::Bool(true);
        }
        if self.pyrowave {
            v["pyrowave"] = Value::Bool(true);
        }
        v
    }
}

/// A control message the client acts on. Unknown types are ignored (§Channels).
#[derive(Debug, Clone, PartialEq)]
pub enum Incoming {
    HelloAck(Box<HelloAck>),
    Error {
        code: String,
        message: Option<String>,
    },
    Bye {
        reason: String,
    },
    /// The agent's answer to our ping.
    Pong {
        id: u64,
        tc: f64,
        ts: f64,
        tw: f64,
    },
    /// The agent's ping; answer with a pong at once.
    Ping {
        id: u64,
        ts: f64,
        tw: f64,
    },
    NackMiss {
        frame_seq: u16,
        frags: Vec<(u16, u16)>,
    },
    Unknown(String),
}

/// Reads a control message into what the client acts on.
pub fn parse_incoming(v: &Value) -> Result<Incoming, ControlError> {
    let ty = v.get("type").and_then(Value::as_str).unwrap_or("");
    let num = |k: &str| v.get(k).and_then(Value::as_f64);
    let bad = |what: &str| ControlError::Malformed(format!("{ty}: {what}"));
    Ok(match ty {
        "hello_ack" => Incoming::HelloAck(Box::new(
            serde_json::from_value(v.clone()).map_err(|e| bad(&e.to_string()))?,
        )),
        "error" => Incoming::Error {
            code: v
                .get("code")
                .and_then(Value::as_str)
                .unwrap_or("internal")
                .to_owned(),
            message: v.get("message").and_then(Value::as_str).map(str::to_owned),
        },
        "bye" => Incoming::Bye {
            reason: v
                .get("reason")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned(),
        },
        "pong" => Incoming::Pong {
            id: num("id").ok_or_else(|| bad("id"))? as u64,
            tc: num("tc").ok_or_else(|| bad("tc"))?,
            ts: num("ts").unwrap_or(0.0),
            tw: num("tw").unwrap_or(0.0),
        },
        "ping" => Incoming::Ping {
            id: num("id").ok_or_else(|| bad("id"))? as u64,
            ts: num("ts").unwrap_or(0.0),
            tw: num("tw").unwrap_or(0.0),
        },
        "nack_miss" => Incoming::NackMiss {
            frame_seq: num("frame_seq").ok_or_else(|| bad("frame_seq"))? as u16,
            frags: v
                .get("frags")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(|r| {
                            let r = r.as_array()?;
                            Some((r.first()?.as_u64()? as u16, r.get(1)?.as_u64()? as u16))
                        })
                        .collect()
                })
                .unwrap_or_default(),
        },
        other => Incoming::Unknown(other.to_owned()),
    })
}

// ---------------------------------------------------------------------------------------------
// Datagrams

/// The 25-byte video header (§Video).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VideoHeader {
    pub pkt_seq: u32,
    pub flags: u8,
    pub config_id: u8,
    pub frame_seq: u16,
    pub frag_index: u16,
    pub frag_count: u16,
    pub ts_90khz: u32,
    pub capture_us: u64,
}

impl VideoHeader {
    pub fn parse(d: &[u8]) -> Option<(Self, &[u8])> {
        if d.len() < VIDEO_HEADER || d[0] != CH_VIDEO {
            return None;
        }
        let h = VideoHeader {
            pkt_seq: u32_at(d, 1),
            flags: d[5],
            config_id: d[6],
            frame_seq: u16_at(d, 7),
            frag_index: u16_at(d, 9),
            frag_count: u16_at(d, 11),
            ts_90khz: u32_at(d, 13),
            capture_us: u64_at(d, 17),
        };
        if h.frag_count == 0 || h.frag_index >= h.frag_count {
            return None;
        }
        Some((h, &d[VIDEO_HEADER..]))
    }

    pub fn write(&self, out: &mut Vec<u8>) {
        out.push(CH_VIDEO);
        out.extend(self.pkt_seq.to_le_bytes());
        out.push(self.flags);
        out.push(self.config_id);
        out.extend(self.frame_seq.to_le_bytes());
        out.extend(self.frag_index.to_le_bytes());
        out.extend(self.frag_count.to_le_bytes());
        out.extend(self.ts_90khz.to_le_bytes());
        out.extend(self.capture_us.to_le_bytes());
    }

    pub fn keyframe(&self) -> bool {
        self.flags & FLAG_KEYFRAME != 0
    }
    pub fn discardable(&self) -> bool {
        self.flags & FLAG_DISCARDABLE != 0
    }
}

/// The 19-byte audio header (§Audio, and §Audio redundancy for `0x06`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AudioHeader {
    pub channel: u8,
    pub pkt_seq: u32,
    pub packet_seq: u16,
    pub ts_48khz: u32,
    pub capture_us: u64,
}

impl AudioHeader {
    pub fn parse(d: &[u8]) -> Option<(Self, &[u8])> {
        if d.len() <= AUDIO_HEADER || (d[0] != CH_AUDIO && d[0] != CH_AUDIO_RED) {
            return None;
        }
        Some((
            AudioHeader {
                channel: d[0],
                pkt_seq: u32_at(d, 1),
                packet_seq: u16_at(d, 5),
                ts_48khz: u32_at(d, 7),
                capture_us: u64_at(d, 11),
            },
            &d[AUDIO_HEADER..],
        ))
    }

    pub fn write(&self, out: &mut Vec<u8>) {
        out.push(self.channel);
        out.extend(self.pkt_seq.to_le_bytes());
        out.extend(self.packet_seq.to_le_bytes());
        out.extend(self.ts_48khz.to_le_bytes());
        out.extend(self.capture_us.to_le_bytes());
    }
}

/// The 14-byte FEC header (§FEC, scheme `xor`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FecHeader {
    pub pkt_seq: u32,
    pub scheme: u8,
    pub frame_seq: u16,
    pub first_frag: u16,
    pub count: u8,
    pub stride: u8,
    pub length_xor: u16,
}

impl FecHeader {
    pub fn parse(d: &[u8]) -> Option<(Self, &[u8])> {
        if d.len() < FEC_HEADER || d[0] != CH_FEC {
            return None;
        }
        let h = FecHeader {
            pkt_seq: u32_at(d, 1),
            scheme: d[5],
            frame_seq: u16_at(d, 6),
            first_frag: u16_at(d, 8),
            count: d[10],
            stride: d[11],
            length_xor: u16_at(d, 12),
        };
        if h.scheme != 1 || !(2..=48).contains(&h.count) || h.stride == 0 {
            return None;
        }
        Some((h, &d[FEC_HEADER..]))
    }

    pub fn write(&self, out: &mut Vec<u8>) {
        out.push(CH_FEC);
        out.extend(self.pkt_seq.to_le_bytes());
        out.push(self.scheme);
        out.extend(self.frame_seq.to_le_bytes());
        out.extend(self.first_frag.to_le_bytes());
        out.push(self.count);
        out.push(self.stride);
        out.extend(self.length_xor.to_le_bytes());
    }
}

/// The `pkt_seq` of any agent → client datagram that carries one (video, audio, redundancy, FEC).
pub fn pkt_seq(d: &[u8]) -> Option<u32> {
    match d.first() {
        Some(&(CH_VIDEO | CH_AUDIO | CH_AUDIO_RED | CH_FEC)) if d.len() >= 5 => Some(u32_at(d, 1)),
        _ => None,
    }
}

/// The 12-byte PyroWave header in front of a PyroWave video payload.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PyroWaveHeader {
    /// 0 packets, 1 part of an oversized block.
    pub kind: u8,
    pub part_index: u8,
    pub part_count: u8,
    pub first_block: u32,
    pub end_block: u32,
}

impl PyroWaveHeader {
    pub fn parse(p: &[u8]) -> Option<(Self, &[u8])> {
        if p.len() < PYROWAVE_HEADER {
            return None;
        }
        Some((
            PyroWaveHeader {
                kind: p[0],
                part_index: p[1],
                part_count: p[2],
                first_block: u32_at(p, 4),
                end_block: u32_at(p, 8),
            },
            &p[PYROWAVE_HEADER..],
        ))
    }

    pub fn write(&self, out: &mut Vec<u8>) {
        out.extend([self.kind, self.part_index, self.part_count, 0]);
        out.extend(self.first_block.to_le_bytes());
        out.extend(self.end_block.to_le_bytes());
    }
}

/// An input datagram (`0x03`): one `input.md` event, JSON.
pub fn input_datagram(event: &Value) -> Vec<u8> {
    let mut out = vec![CH_INPUT];
    out.extend(serde_json::to_vec(event).expect("a JSON value serialises"));
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn serial_arithmetic_wraps() {
        assert!(after16(1, 0xffff));
        assert!(!after16(0xffff, 1));
        assert!(!after16(5, 5));
        assert!(after32(0, u32::MAX));
        assert!(after8(0, 255));
        assert!(!after8(0, 128));
        assert!(!after8(1, 2));
    }

    #[test]
    fn control_framing_round_trips_and_caps_length() {
        let mut r = ControlReader::default();
        let a = frame_control(&json!({"type": "ping", "id": 1, "ts": 2.0, "tw": 3.0}));
        let b = frame_control(&json!({"type": "bye", "reason": "session_ended"}));
        let mut both = a.clone();
        both.extend(&b);
        r.push(&both[..3]);
        assert_eq!(r.next_message().unwrap(), None);
        r.push(&both[3..]);
        let m = r.next_message().unwrap().unwrap();
        assert_eq!(
            parse_incoming(&m).unwrap(),
            Incoming::Ping {
                id: 1,
                ts: 2.0,
                tw: 3.0
            }
        );
        let m = r.next_message().unwrap().unwrap();
        assert_eq!(
            parse_incoming(&m).unwrap(),
            Incoming::Bye {
                reason: "session_ended".into()
            }
        );
        assert_eq!(r.next_message().unwrap(), None);

        let mut r = ControlReader::default();
        r.push(&((64 * 1024 + 1) as u32).to_le_bytes());
        assert_eq!(r.next_message(), Err(ControlError::TooLong(64 * 1024 + 1)));
    }

    #[test]
    fn hello_ack_parses_with_pyrowave_fields_and_unknown_types_are_ignored() {
        let v = json!({"type": "hello_ack", "wt_proto": 1, "config_id": 3,
            "video": {"codec": "pyrowave", "description_b64": "UFdWMQ==", "width": 1920,
                      "height": 1080, "fps": 60,
                      "color_space": {"primaries": "bt709", "transfer": "bt709",
                                      "matrix": "bt709", "full_range": false}},
            "audio": {"codec": "opus", "channels": 2, "sample_rate": 48000, "ptime_ms": 10,
                      "redundancy": 1},
            "mic": null, "fec": "xor", "retransmit_window_ms": 250, "added": true});
        let Incoming::HelloAck(ack) = parse_incoming(&v).unwrap() else {
            panic!()
        };
        assert!(ack.is_pyrowave());
        assert_eq!(ack.config_id, 3);
        assert_eq!(ack.audio.unwrap().redundancy, Some(1));
        assert_eq!(
            parse_incoming(&json!({"type": "future_thing"})).unwrap(),
            Incoming::Unknown("future_thing".into())
        );
    }

    #[test]
    fn hello_names_this_client_and_its_options() {
        let h = Hello {
            token: "t".into(),
            session_id: "s".into(),
            fec: true,
            audio_red: true,
            pyrowave: true,
        };
        let v = h.to_json();
        assert_eq!(v["client"], "native");
        assert_eq!(v["wt_proto"], 1);
        assert_eq!(v["fec"], json!(["xor"]));
        assert_eq!(v["pyrowave"], true);
        let h = Hello {
            pyrowave: false,
            audio_red: false,
            ..h
        };
        assert!(h.to_json().get("pyrowave").is_none());
        assert!(h.to_json().get("audio_red").is_none());
    }

    #[test]
    fn datagram_headers_round_trip() {
        let v = VideoHeader {
            pkt_seq: 7,
            flags: FLAG_KEYFRAME | FLAG_DISCARDABLE,
            config_id: 2,
            frame_seq: 65535,
            frag_index: 3,
            frag_count: 9,
            ts_90khz: 1234,
            capture_us: 1 << 40,
        };
        let mut d = Vec::new();
        v.write(&mut d);
        d.extend([1, 2, 3]);
        assert_eq!(d.len(), VIDEO_HEADER + 3);
        let (back, payload) = VideoHeader::parse(&d).unwrap();
        assert_eq!(back, v);
        assert_eq!(payload, &[1, 2, 3]);
        assert_eq!(pkt_seq(&d), Some(7));
        // frag_index past frag_count.
        let mut bad = d.clone();
        bad[9] = 9;
        assert!(VideoHeader::parse(&bad).is_none());

        let a = AudioHeader {
            channel: CH_AUDIO_RED,
            pkt_seq: 1,
            packet_seq: 2,
            ts_48khz: 3,
            capture_us: 4,
        };
        let mut d = Vec::new();
        a.write(&mut d);
        assert!(
            AudioHeader::parse(&d).is_none(),
            "an empty Opus packet is not audio"
        );
        d.push(0xfc);
        assert_eq!(AudioHeader::parse(&d).unwrap().0, a);

        let f = FecHeader {
            pkt_seq: 9,
            scheme: 1,
            frame_seq: 4,
            first_frag: 0,
            count: 4,
            stride: 1,
            length_xor: 0x55,
        };
        let mut d = Vec::new();
        f.write(&mut d);
        assert_eq!(FecHeader::parse(&d).unwrap().0, f);

        let p = PyroWaveHeader {
            kind: 1,
            part_index: 1,
            part_count: 2,
            first_block: 10,
            end_block: 12,
        };
        let mut d = Vec::new();
        p.write(&mut d);
        assert_eq!(PyroWaveHeader::parse(&d).unwrap().0, p);
        assert_eq!(pkt_seq(&[CH_PROBE]), None);
    }

    /// Any chunking of a valid control stream yields the same messages; random and mutated
    /// bytes never panic the reader or the message parser, and the reader never holds more
    /// than one capped message plus the chunk it was given.
    #[test]
    fn the_control_reader_holds_on_arbitrary_streams() {
        let messages = [
            json!({"type": "ping", "id": 1, "ts": 2.0, "tw": 3.0}),
            json!({"type": "bye", "reason": "session_ended"}),
            json!({"type": "codec_fallback", "config_id": 2, "reason": "decode_error"}),
            json!({"type": "nack_miss", "frame_seq": 9}),
            json!({"type": "hello_ack", "wt_proto": 1, "video": {"codec": "h264"}}),
        ];
        let stream: Vec<u8> = messages.iter().flat_map(frame_control).collect();
        let mut rng = crate::test_rng::Rng::new(0x5eed_0004);
        for _ in 0..500 {
            let mut r = ControlReader::default();
            let mut got = Vec::new();
            let mut at = 0;
            while at < stream.len() {
                let take = (1 + rng.below(40)).min(stream.len() - at);
                r.push(&stream[at..at + take]);
                at += take;
                while let Some(m) = r.next_message().unwrap() {
                    got.push(m);
                }
            }
            assert_eq!(got, messages);
        }
        for _ in 0..3000 {
            let input = if rng.chance(3) {
                let n = rng.below(256);
                rng.bytes(n)
            } else {
                rng.mutate(&stream)
            };
            let mut r = ControlReader::default();
            let mut at = 0;
            'feed: while at < input.len() {
                let take = (1 + rng.below(64)).min(input.len() - at);
                r.push(&input[at..at + take]);
                at += take;
                loop {
                    match r.next_message() {
                        Ok(Some(m)) => {
                            let _ = parse_incoming(&m);
                        }
                        Ok(None) => break,
                        Err(_) => break 'feed,
                    }
                }
                assert!(r.buf.len() <= 4 + MAX_CONTROL_MESSAGE + 64);
            }
        }
    }
}
