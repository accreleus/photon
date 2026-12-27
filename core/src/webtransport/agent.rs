//! A scripted WebTransport agent (feature `webtransport-agent`): the server side of
//! `transport-webtransport.md` that fake-quasar serves and core's integration tests drive.
//!
//! It listens on a loopback QUIC socket with a self-signed ECDSA P-256 leaf valid for 13 days
//! (§Certificates), so a client pins it by hash exactly as it would a real agent's. On a valid
//! `hello` it sends `hello_ack`, then frames at the script's rate: PyroWave frames packed per
//! `codec-pyrowave.md` §Packing, or opaque standard-codec access units fragmented per §Video,
//! plus 10 ms audio packets with their redundancy copies. It logs what the client sends (input,
//! feedback, `codec_fallback`, NACKs, keyframe requests) and can inject the faults a fallback
//! test needs: a refused `hello`, `session_not_ready`, dropped datagrams, a codec switch, a `bye`
//! and silence.
//!
//! Dev and test only. It is not an agent: it authorises nothing beyond comparing one token.

use crate::timing::{Duration, Instant, SystemTime, UNIX_EPOCH};
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::{Arc, Mutex};

use base64::Engine;
use serde_json::{json, Value};
use wtransport::tls::{Certificate, CertificateChain, PrivateKey};
use wtransport::{Endpoint, Identity, ServerConfig};

use super::packing::packetize_pyrowave;
use super::wire::{
    frame_control, AudioHeader, ControlReader, VideoHeader, CH_AUDIO, CH_AUDIO_RED, CH_INPUT,
    FLAG_DISCARDABLE, FLAG_KEYFRAME, VIDEO_HEADER,
};

/// What the agent streams.
#[derive(Debug, Clone)]
pub enum AgentVideo {
    /// PyroWave frames (each the SOF then blocks) under the 24-byte `PWV1Header`.
    PyroWave {
        pwv1_header: Vec<u8>,
        frames: Vec<Vec<u8>>,
    },
    /// Opaque standard-codec access units (the client in these tests does not decode them).
    Standard {
        codec: String,
        frames: Vec<Vec<u8>>,
        width: u32,
        height: u32,
    },
}

/// The script one connection follows.
#[derive(Debug, Clone)]
pub struct AgentScript {
    pub token: String,
    pub session_id: String,
    pub fps: u32,
    pub video: AgentVideo,
    /// The standard codec a PyroWave session steps down to (on `codec_fallback` or
    /// `switch_after`).
    pub standard: Option<AgentVideo>,
    pub audio: bool,
    /// The codec the audio is declared as. The packets are Opus whatever it says.
    pub audio_codec: String,
    /// Refuse `hello` with this `error.code`.
    pub refuse: Option<String>,
    /// Answer `session_not_ready` this many times first.
    pub not_ready: u32,
    /// Drop every n-th video datagram (`Some(1)` drops all).
    pub drop_every: Option<u32>,
    /// Switch to the standard codec after this many frames, with this `codec_switch_reason`.
    pub switch_after: Option<(u32, String)>,
    /// Send `bye` with this reason after this many frames.
    pub bye_after: Option<(u32, String)>,
    /// Stop sending anything after this many frames.
    pub silent_after: Option<u32>,
    /// PyroWave payload room per datagram (the 1200-byte budget leaves about 1111).
    pub room: usize,
    /// Wait this long after `hello_ack` before the first frame, as a host that is still
    /// starting its capture does: the client's loader is up meanwhile.
    pub media_after: Duration,
    /// After `hello_ack`, never read the control stream again, with a stream window too small
    /// for more than a few messages: the client's control writes run out of credit while the
    /// connection itself (keep-alives, datagrams) stays healthy.
    pub stall_control: bool,
}

impl AgentScript {
    pub fn new(token: &str, session_id: &str, video: AgentVideo) -> Self {
        AgentScript {
            token: token.into(),
            session_id: session_id.into(),
            fps: 60,
            video,
            standard: None,
            audio: true,
            audio_codec: "opus".into(),
            refuse: None,
            not_ready: 0,
            drop_every: None,
            switch_after: None,
            bye_after: None,
            silent_after: None,
            room: 1111,
            media_after: Duration::ZERO,
            stall_control: false,
        }
    }
}

/// What the client sent, for assertions and the fake's request log.
#[derive(Debug, Clone, Default)]
pub struct AgentLog {
    pub connections: u32,
    /// Where each connection came from.
    pub clients: Vec<SocketAddr>,
    pub hellos: Vec<Value>,
    pub inputs: Vec<Value>,
    pub input_datagrams: Vec<Value>,
    pub feedback: u32,
    pub last_feedback: Option<Value>,
    pub pings: u32,
    pub codec_fallbacks: Vec<String>,
    pub keyframe_requests: Vec<String>,
    pub nacks: u32,
    pub byes: Vec<String>,
    pub frames_sent: u32,
}

/// A running agent.
pub struct FakeAgent {
    pub addr: SocketAddr,
    /// SHA-256 of the leaf's DER: the launch response's `cert_hashes` value.
    pub cert_sha256: [u8; 32],
    pub log: Arc<Mutex<AgentLog>>,
    endpoint: Arc<Endpoint<wtransport::endpoint::endpoint_side::Server>>,
}

impl FakeAgent {
    /// `https://127.0.0.1:<port>/wt`, or the address it was started at.
    pub fn url(&self) -> String {
        format!("https://{}/wt", self.addr)
    }

    /// `cert_hashes[0].value`, base64.
    pub fn cert_hash_b64(&self) -> String {
        base64::engine::general_purpose::STANDARD.encode(self.cert_sha256)
    }

    pub fn log(&self) -> AgentLog {
        self.log.lock().unwrap().clone()
    }

    /// The log as soon as `done` holds for it, or as it stands after ten seconds, for the caller to
    /// say what is missing. What a client sends is on the wire a moment before it is logged here,
    /// and on a busy machine that moment can be long. Blocks: not for a runtime's own thread.
    pub fn log_once(&self, done: impl Fn(&AgentLog) -> bool) -> AgentLog {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let log = self.log();
            if done(&log) || Instant::now() >= deadline {
                return log;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

impl Drop for FakeAgent {
    fn drop(&mut self) {
        self.endpoint.close(wtransport::VarInt::from_u32(0), b"");
    }
}

/// A certificate with its key, and the leaf's SHA-256.
type Shown = (Identity, [u8; 32]);

fn identity() -> Result<Shown, String> {
    let key =
        rcgen::KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256).map_err(|e| e.to_string())?;
    let mut params =
        rcgen::CertificateParams::new(vec!["localhost".to_owned(), "127.0.0.1".to_owned()])
            .map_err(|e| e.to_string())?;
    let now = time::OffsetDateTime::now_utc();
    params.not_before = now - time::Duration::hours(1);
    params.not_after = now + time::Duration::days(13) - time::Duration::hours(1);
    let cert = params.self_signed(&key).map_err(|e| e.to_string())?;
    let der = cert.der().to_vec();
    let hash = crate::tls_pin::fingerprint(&der);
    let chain = CertificateChain::single(Certificate::from_der(der).map_err(|e| e.to_string())?);
    Ok((
        Identity::new(chain, PrivateKey::from_der_pkcs8(key.serialize_der())),
        hash,
    ))
}

/// Starts the agent on `runtime`, listening on `127.0.0.1:port` (0 for any free port).
pub fn start(
    runtime: &tokio::runtime::Handle,
    script: AgentScript,
    port: u16,
) -> Result<FakeAgent, String> {
    start_at(runtime, script, (Ipv4Addr::LOCALHOST, port).into())
}

/// [`start`], listening on `at`.
pub fn start_at(
    runtime: &tokio::runtime::Handle,
    script: AgentScript,
    at: SocketAddr,
) -> Result<FakeAgent, String> {
    start_as(runtime, script, at, identity()?)
}

/// [`start_at`], showing the certificate `shown`.
pub(super) fn start_as(
    runtime: &tokio::runtime::Handle,
    script: AgentScript,
    at: SocketAddr,
    (identity, cert_sha256): Shown,
) -> Result<FakeAgent, String> {
    let mut transport = wtransport::quinn::TransportConfig::default();
    if script.stall_control {
        // Room for the `hello` and little more: an unread stream runs dry in a second or two.
        transport.stream_receive_window(wtransport::quinn::VarInt::from_u32(2048));
    }
    let config = ServerConfig::builder()
        .with_bind_address(at)
        .with_custom_transport(identity, transport)
        .keep_alive_interval(Some(Duration::from_secs(1)))
        .build();
    let endpoint = {
        let _guard = runtime.enter();
        Arc::new(Endpoint::server(config).map_err(|e| format!("bind: {e}"))?)
    };
    let addr = endpoint.local_addr().map_err(|e| e.to_string())?;
    let log = Arc::new(Mutex::new(AgentLog::default()));
    let accept_endpoint = endpoint.clone();
    let accept_log = log.clone();
    runtime.spawn(async move {
        let script = Arc::new(script);
        loop {
            let incoming = accept_endpoint.accept().await;
            let (script, log) = (script.clone(), accept_log.clone());
            tokio::spawn(async move {
                let Ok(request) = incoming.await else { return };
                let Ok(conn) = request.accept().await else {
                    return;
                };
                serve(conn, &script, &log).await;
            });
        }
    });
    Ok(FakeAgent {
        addr,
        cert_sha256,
        log,
        endpoint,
    })
}

/// Payload room after the video header in one datagram on this connection.
fn max_payload(conn: &wtransport::Connection) -> usize {
    conn.max_datagram_size().unwrap_or(1148).min(1200 - 52) - VIDEO_HEADER
}

fn wall_us() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_micros() as u64
}

fn hello_ack(
    script: &AgentScript,
    video: &AgentVideo,
    config_id: u8,
    reason: Option<&str>,
    red: bool,
) -> Value {
    let video_json = match video {
        AgentVideo::PyroWave { pwv1_header, .. } => {
            let h = crate::pyrowave::SequenceHeader::from_pwv1(pwv1_header).expect("a PWV1 header");
            json!({"codec": "pyrowave",
                "description_b64": base64::engine::general_purpose::STANDARD.encode(pwv1_header),
                "width": h.width, "height": h.height, "fps": script.fps,
                "color_space": {"primaries": "bt709", "transfer": "bt709", "matrix": "bt709",
                                "full_range": h.full_range}})
        }
        AgentVideo::Standard {
            codec,
            width,
            height,
            ..
        } => json!({"codec": codec,
            "description_b64": base64::engine::general_purpose::STANDARD.encode(b"cfg"),
            "width": width, "height": height, "fps": script.fps}),
    };
    let mut ack = json!({"type": "hello_ack", "wt_proto": 1, "config_id": config_id,
        "video": video_json,
        "audio": if script.audio { json!({"codec": script.audio_codec, "channels": 2, "sample_rate": 48000,
                                          "ptime_ms": 10}) } else { Value::Null },
        "mic": Value::Null, "fec": Value::Null, "retransmit_window_ms": 250});
    if red && script.audio {
        ack["audio"]["redundancy"] = json!(1);
    }
    if let Some(r) = reason {
        ack["codec_switch_reason"] = json!(r);
    }
    ack
}

/// A 10 ms Opus packet: TOC config 30 (CELT FB 10 ms), stereo, one frame of silence.
const OPUS_SILENCE_10MS: [u8; 3] = [0xf4, 0xff, 0xfe];

async fn serve(conn: wtransport::Connection, script: &AgentScript, log: &Arc<Mutex<AgentLog>>) {
    {
        let mut l = log.lock().unwrap();
        l.connections += 1;
        l.clients.push(conn.remote_address());
    }
    let Ok((mut send, mut recv)) = conn.accept_bi().await else {
        return;
    };
    let mut reader = ControlReader::default();
    let mut buf = vec![0u8; 64 * 1024];
    // hello
    let hello = loop {
        if let Ok(Some(m)) = reader.next_message() {
            break m;
        }
        match tokio::time::timeout(Duration::from_secs(5), recv.read(&mut buf)).await {
            Ok(Ok(Some(n))) => reader.push(&buf[..n]),
            _ => {
                conn.close(wtransport::VarInt::from_u32(4400), b"no hello");
                return;
            }
        }
    };
    log.lock().unwrap().hellos.push(hello.clone());
    let refuse = |code: &str| json!({"type": "error", "code": code, "message": "scripted"});
    let close_code = |code: &str| match code {
        "auth_failed" => 4401,
        "session_ended" => 4404,
        _ => 4400,
    };
    let not_ready_left = {
        let l = log.lock().unwrap();
        script.not_ready.saturating_sub(l.hellos.len() as u32 - 1)
    };
    let code = if not_ready_left > 0 {
        Some("session_not_ready".to_owned())
    } else if hello["token"] != script.token.as_str()
        || hello["session_id"] != script.session_id.as_str()
    {
        Some("auth_failed".to_owned())
    } else {
        script.refuse.clone()
    };
    if let Some(code) = code {
        let _ = send.write_all(&frame_control(&refuse(&code))).await;
        tokio::time::sleep(Duration::from_millis(50)).await;
        conn.close(
            wtransport::VarInt::from_u32(close_code(&code)),
            code.as_bytes(),
        );
        return;
    }
    let red = hello["audio_red"] == true;
    let wants_pyrowave = hello["pyrowave"] == true;
    // A client that did not offer PyroWave gets the standard codec (`client_no_decoder`).
    let (mut video, reason) = match (&script.video, wants_pyrowave, &script.standard) {
        (AgentVideo::PyroWave { .. }, false, Some(std)) => (std.clone(), Some("client_no_decoder")),
        (v, _, _) => (
            v.clone(),
            matches!(v, AgentVideo::PyroWave { .. }).then_some("launch"),
        ),
    };
    let mut config_id: u8 = 0;
    if send
        .write_all(&frame_control(&hello_ack(
            script, &video, config_id, reason, red,
        )))
        .await
        .is_err()
    {
        return;
    }

    let conn = Arc::new(conn);
    let (switch_tx, mut switch_rx) = tokio::sync::mpsc::unbounded_channel::<String>();
    // The control reader: logs what the client sends and answers pings.
    let (reply_tx, mut reply_rx) = tokio::sync::mpsc::unbounded_channel::<Value>();
    if script.stall_control {
        // Hold the stream open, unread, until the connection ends: no credit is ever granted.
        let conn = conn.clone();
        tokio::spawn(async move {
            let _recv = recv;
            let _reply = reply_tx;
            let _switch = switch_tx;
            conn.closed().await;
        });
    } else {
        let log = log.clone();
        let reply_tx = reply_tx.clone();
        tokio::spawn(async move {
            loop {
                while let Ok(Some(m)) = reader.next_message() {
                    let mut l = log.lock().unwrap();
                    match m["type"].as_str().unwrap_or("") {
                        "input" => l.inputs.push(m["event"].clone()),
                        "feedback" => {
                            l.feedback += 1;
                            l.last_feedback = Some(m.clone());
                        }
                        "ping" => {
                            l.pings += 1;
                            let mut p = m.clone();
                            p["type"] = json!("pong");
                            p["ts"] = json!(0.0);
                            p["tw"] = json!(wall_us() as f64 / 1000.0);
                            let _ = reply_tx.send(p);
                        }
                        "codec_fallback" => {
                            l.codec_fallbacks
                                .push(m["reason"].as_str().unwrap_or("").to_owned());
                            let _ = switch_tx.send("client_decode_error".into());
                        }
                        "keyframe_request" => l
                            .keyframe_requests
                            .push(m["reason"].as_str().unwrap_or("").to_owned()),
                        "nack" => l.nacks += 1,
                        "bye" => l.byes.push(m["reason"].as_str().unwrap_or("").to_owned()),
                        _ => {}
                    }
                }
                match recv.read(&mut buf).await {
                    Ok(Some(n)) => reader.push(&buf[..n]),
                    _ => return,
                }
            }
        });
    }
    // Input datagrams.
    {
        let (conn, log) = (conn.clone(), log.clone());
        tokio::spawn(async move {
            while let Ok(d) = conn.receive_datagram().await {
                if d.first() == Some(&CH_INPUT) {
                    if let Ok(v) = serde_json::from_slice::<Value>(&d[1..]) {
                        log.lock().unwrap().input_datagrams.push(v);
                    }
                }
            }
        });
    }

    tokio::time::sleep(script.media_after).await;
    let interval = Duration::from_secs_f64(1.0 / f64::from(script.fps.max(1)));
    let mut ticker = tokio::time::interval(interval);
    let mut audio_ticker = tokio::time::interval(Duration::from_millis(10));
    let mut pkt_seq: u32 = 0;
    let mut frame_seq: u16 = 0;
    let mut sent_frames: u32 = 0;
    let mut datagram_index: u32 = 0;
    let mut packet_seq: u16 = 0;
    let mut last_audio: Option<(u16, u32, u64)> = None;
    let mut ts_90khz: u32 = 0;
    let mut silent = false;
    loop {
        tokio::select! {
            Some(msg) = reply_rx.recv() => {
                if send.write_all(&frame_control(&msg)).await.is_err() { return; }
            }
            Some(why) = switch_rx.recv() => {
                if let (AgentVideo::PyroWave { .. }, Some(std)) = (&video, &script.standard) {
                    video = std.clone();
                    config_id = config_id.wrapping_add(1);
                    if send.write_all(&frame_control(&hello_ack(script, &video, config_id, Some(&why), red))).await.is_err() {
                        return;
                    }
                }
            }
            _ = audio_ticker.tick(), if script.audio && !silent => {
                let capture_us = wall_us();
                let ts = u32::from(packet_seq) * 480;
                if red {
                    if let Some((seq, t, c)) = last_audio {
                        let mut d = Vec::new();
                        AudioHeader { channel: CH_AUDIO_RED, pkt_seq, packet_seq: seq, ts_48khz: t, capture_us: c }.write(&mut d);
                        d.extend(OPUS_SILENCE_10MS);
                        pkt_seq = pkt_seq.wrapping_add(1);
                        let _ = conn.send_datagram(d);
                    }
                }
                let mut d = Vec::new();
                AudioHeader { channel: CH_AUDIO, pkt_seq, packet_seq, ts_48khz: ts, capture_us }.write(&mut d);
                d.extend(OPUS_SILENCE_10MS);
                pkt_seq = pkt_seq.wrapping_add(1);
                let _ = conn.send_datagram(d);
                last_audio = Some((packet_seq, ts, capture_us));
                packet_seq = packet_seq.wrapping_add(1);
            }
            _ = ticker.tick(), if !silent => {
                if let Some((after, why)) = &script.switch_after {
                    if sent_frames == *after && matches!(video, AgentVideo::PyroWave { .. }) {
                        if let Some(std) = &script.standard {
                            video = std.clone();
                            config_id = config_id.wrapping_add(1);
                            if send.write_all(&frame_control(&hello_ack(script, &video, config_id, Some(why), red))).await.is_err() {
                                return;
                            }
                        }
                    }
                }
                if let Some((after, why)) = &script.bye_after {
                    if sent_frames == *after {
                        let _ = send.write_all(&frame_control(&json!({"type": "bye", "reason": why}))).await;
                        tokio::time::sleep(Duration::from_millis(50)).await;
                        let code = if why == "taken_over" { 4410 } else { 4404 };
                        conn.close(wtransport::VarInt::from_u32(code), why.as_bytes());
                        return;
                    }
                }
                if script.silent_after == Some(sent_frames) {
                    silent = true;
                    continue;
                }
                let (payloads, flags) = match &video {
                    AgentVideo::PyroWave { pwv1_header, frames } => {
                        let h = crate::pyrowave::SequenceHeader::from_pwv1(pwv1_header).expect("header");
                        let n = crate::pyrowave::Layout::new(h.width, h.height).expect("layout").total_blocks;
                        let frame = &frames[sent_frames as usize % frames.len()];
                        let room = script.room.min(max_payload(&conn) - super::wire::PYROWAVE_HEADER);
                        (packetize_pyrowave(frame, n, room), FLAG_KEYFRAME | FLAG_DISCARDABLE)
                    }
                    AgentVideo::Standard { frames, .. } => {
                        let frame = &frames[sent_frames as usize % frames.len()];
                        let room = max_payload(&conn);
                        let parts = frame.chunks(room).map(<[u8]>::to_vec).collect();
                        // Every access unit here is a keyframe: the fake's frames are opaque.
                        (parts, FLAG_KEYFRAME)
                    }
                };
                let capture_us = wall_us();
                let count = payloads.len() as u16;
                for (i, p) in payloads.into_iter().enumerate() {
                    datagram_index += 1;
                    let seq = pkt_seq;
                    pkt_seq = pkt_seq.wrapping_add(1);
                    if script.drop_every.is_some_and(|k| k > 0 && datagram_index.is_multiple_of(k)) {
                        continue;
                    }
                    let mut d = Vec::with_capacity(VIDEO_HEADER + p.len());
                    VideoHeader { pkt_seq: seq, flags, config_id, frame_seq, frag_index: i as u16,
                                  frag_count: count, ts_90khz, capture_us }.write(&mut d);
                    d.extend(p);
                    let _ = conn.send_datagram(d);
                }
                frame_seq = frame_seq.wrapping_add(1);
                ts_90khz = ts_90khz.wrapping_add(90_000 / script.fps.max(1));
                sent_frames += 1;
                log.lock().unwrap().frames_sent = sent_frames;
            }
            _ = conn.closed() => return,
        }
    }
}
