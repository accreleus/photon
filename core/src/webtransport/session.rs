//! One WebTransport media connection (`transport-webtransport.md`): connect with the launch's
//! trust, `hello` / `hello_ack`, then the datagram demux and the control stream until it closes.
//!
//! The session owns the transport and the reassembly; it decodes nothing. It hands the caller
//! whole frames ([`FrameSlot`] or [`WtEvent::PyroWave`], [`WtEvent::AccessUnit`]), audio packets and the
//! configuration they belong to, and takes input and codec requests back
//! ([`WtCommand`]). A connection that ends says why ([`WtClose`]), and
//! [`WtClose::fallback_reason`] maps that onto `control-api.md` §Transport fallback.
//!
//! Timings follow the web client (`webTransportMedia.ts`): a 10 s handshake deadline per attempt
//! and 60 s for the whole connect, a ping every second, feedback every 50 ms, a `session_not_ready` retry after 250 ms, and a frame
//! held at most 1 s for a `hello_ack` it has not seen.

use crate::timing::{Duration, Instant};
use std::collections::VecDeque;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use serde_json::{json, Value};
use tokio::sync::mpsc;
use url::{Host, Url};
use wtransport::config::{DnsLookupFuture, DnsResolver, IpBindConfig, TokioDnsResolver};
use wtransport::{ClientConfig, Endpoint};

use super::audio::{AudioDeduper, AudioPacket};
use super::feedback::FeedbackRecorder;
use super::pyrowave_rx::{PyroWaveReceiver, ReadyFrame};
use super::reassembly::{AccessUnit, AuEvent, Reassembler};
use super::trust::client_tls;
use super::wire::{
    after8, frame_control, input_datagram, parse_incoming, pkt_seq, AudioHeader, ControlReader,
    FecHeader, Hello, HelloAck, Incoming, VideoHeader, CH_AUDIO, CH_AUDIO_RED, CH_FEC, CH_VIDEO,
};
use crate::media_candidate::TrustPolicy;
use crate::pyrowave::SequenceHeader;

/// The handshake deadline: the agent's address found, session up and `hello_ack` received, per
/// attempt.
pub const HANDSHAKE_DEADLINE: Duration = Duration::from_secs(10);
/// The whole connect, every `session_not_ready` retry included (spec §4: 60 s overall).
pub const CONNECT_DEADLINE: Duration = Duration::from_secs(60);
/// How long one control-stream write may wait for the agent's stream credit. An agent that
/// stops granting it would otherwise stall the session loop for good, with QUIC keep-alives
/// still answered; past this the connection is closed as lost.
pub const CONTROL_WRITE_DEADLINE: Duration = Duration::from_secs(1);
/// `session_not_ready`: retry the same token after this long, within its TTL.
pub const NOT_READY_RETRY: Duration = Duration::from_millis(250);
/// Retries of a `session_not_ready` before giving up (well inside a 60 s token).
pub const NOT_READY_RETRIES: u32 = 40;
/// Ping cadence on the control stream.
pub const PING_INTERVAL: Duration = Duration::from_secs(1);
/// A frame whose `config_id` has no `hello_ack` is held this long at most.
pub const UNKNOWN_CONFIG_HOLD: Duration = Duration::from_secs(1);
/// The timer that drives deadlines, NACKs and feedback.
pub const TICK: Duration = Duration::from_millis(2);
/// No media datagram for this long: the stream is lost. Control traffic (pongs) does not count:
/// an agent that answers pings but sends no frames is not streaming.
pub const SILENCE_LOST: Duration = Duration::from_secs(5);
/// How long a `bye` gets to reach the agent before the connection closes.
pub const BYE_FLUSH: Duration = Duration::from_millis(100);
/// Datagrams held for an unknown configuration, at most.
const MAX_HELD_DATAGRAMS: usize = 8192;

/// Where to connect, from the launch response's `transport_options.webtransport`.
#[derive(Debug, Clone)]
pub struct WtTarget {
    pub url: String,
    pub token: String,
    pub session_id: String,
    pub cert_hashes: Vec<[u8; 32]>,
    /// The control plane's trust for this server, used when `cert_hashes` is empty.
    pub trust: TrustPolicy,
}

/// What this client offers in `hello`, and where PyroWave frames go.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WtOptions {
    /// The PyroWave decoder is built on this device.
    pub pyrowave: bool,
    pub audio_red: bool,
    pub fec: bool,
    /// The negotiated stream's pixel count: a PyroWave header asking for more is refused.
    pub max_pixels: u64,
    /// Where PyroWave frames go: this slot, which keeps only the newest
    /// [`LATEST_FRAMES`], or, when `None`, every frame as a [`WtEvent::PyroWave`] (lossless,
    /// for tests and tools that read every frame).
    pub frame_slot: Option<FrameSlot>,
}

impl Default for WtOptions {
    fn default() -> Self {
        WtOptions {
            pyrowave: false,
            audio_red: true,
            fec: true,
            max_pixels: 3840 * 2160,
            frame_slot: None,
        }
    }
}

/// PyroWave frames a [`FrameSlot`] keeps: the one being decoded can be followed by one more.
pub const LATEST_FRAMES: usize = 2;

/// The newest PyroWave frames, handed from the session to the decoder. PyroWave is intra-only,
/// so once a newer frame is here an older one is never needed: a decoder that falls behind
/// skips frames instead of queueing them, and the session never waits for it.
#[derive(Debug, Clone, Default)]
pub struct FrameSlot(Arc<SlotInner>);

#[derive(Debug, Default)]
struct SlotInner {
    frames: Mutex<VecDeque<ReadyFrame>>,
    ready: tokio::sync::Notify,
    replaced: AtomicU64,
}

impl PartialEq for FrameSlot {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for FrameSlot {}

impl FrameSlot {
    /// Adds a frame, dropping the oldest held when the slot is full.
    pub fn push(&self, frame: ReadyFrame) {
        if let Ok(mut q) = self.0.frames.lock() {
            if q.len() >= LATEST_FRAMES {
                q.pop_front();
                self.0.replaced.fetch_add(1, Ordering::Relaxed);
            }
            q.push_back(frame);
        }
        self.0.ready.notify_one();
    }

    /// The oldest frame held, if any.
    pub fn take(&self) -> Option<ReadyFrame> {
        self.0.frames.lock().ok()?.pop_front()
    }

    /// Resolves once a frame has been pushed since the last wake (it may already be taken).
    pub async fn ready(&self) {
        self.0.ready.notified().await;
    }

    /// Frames dropped unseen because newer ones arrived.
    pub fn replaced(&self) -> u64 {
        self.0.replaced.load(Ordering::Relaxed)
    }
}

/// Hands PyroWave frames on: to the slot when there is one, else as events.
fn deliver_frames(
    slot: &Option<FrameSlot>,
    frames: Vec<ReadyFrame>,
    events: &mpsc::UnboundedSender<WtEvent>,
) {
    for f in frames {
        match slot {
            Some(slot) => slot.push(f),
            None => {
                let _ = events.send(WtEvent::PyroWave(f));
            }
        }
    }
}

/// Why a connection ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WtClose {
    /// The client closed it (`bye client_closed`).
    ClientClosed,
    /// `hello` was refused with this `error.code`.
    Refused {
        code: String,
        message: Option<String>,
    },
    /// The agent said `bye` (or closed with a code that means one).
    Bye {
        reason: String,
    },
    ConnectFailed(String),
    ConnectTimeout,
    /// A protocol violation by the agent.
    Protocol(String),
    /// The connection died or went silent.
    Lost(String),
}

impl WtClose {
    /// The `transport.fallback` reason for this close, or `None` when the view stops instead
    /// (the session ended, it was taken over, or the user closed it).
    pub fn fallback_reason(&self) -> Option<&'static str> {
        match self {
            WtClose::ClientClosed => None,
            WtClose::Refused { code, .. } => match code.as_str() {
                "session_ended" | "taken_over" => None,
                "auth_failed" => Some("auth_failed"),
                "unsupported_version" => Some("unsupported_version"),
                "takeover_rate_limited" => Some("takeover_rate_limited"),
                _ => Some("internal"),
            },
            WtClose::Bye { reason } => match reason.as_str() {
                "taken_over" | "session_ended" => None,
                _ => Some("stream_lost"),
            },
            WtClose::ConnectFailed(_) => Some("connect_failed"),
            WtClose::ConnectTimeout => Some("connect_timeout"),
            WtClose::Protocol(_) => Some("internal"),
            WtClose::Lost(_) => Some("stream_lost"),
        }
    }
}

/// Counters for the HUD and stats, sent once a second.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct WtStats {
    pub datagrams: u64,
    pub bytes: u64,
    pub rtt_ms: f64,
    pub pyrowave: super::pyrowave_rx::RxCounters,
    pub access_units: super::reassembly::AuCounters,
    pub audio_packets: u64,
    pub audio_recovered_by_copy: u64,
    pub held_unknown_config: u64,
}

#[derive(Debug, Clone, PartialEq)]
pub enum WtEvent {
    /// A `hello_ack`: the first, or a new configuration (a resize, a codec switch).
    Configured(Box<HelloAck>),
    PyroWave(ReadyFrame),
    AccessUnit(AccessUnit),
    Audio(AudioPacket),
    /// A ping round trip: client clock (`tc`, ms) and the agent's wall clock (`tw`, Unix ms).
    Pong {
        rtt: Duration,
        tc_ms: f64,
        tw_ms: f64,
    },
    Stats(WtStats),
    Closed(WtClose),
}

#[derive(Debug, Clone, PartialEq)]
pub enum WtCommand {
    /// A press or release: on the control stream (§Input on the control stream).
    InputReliable(Value),
    /// Continuous input: a `0x03` datagram.
    InputDatagram(Value),
    /// `codec_fallback`: PyroWave cannot go on; at most once per configuration.
    CodecFallback(String),
    KeyframeRequest(&'static str),
    /// The decoder was reset or failed: `decoded` no longer holds.
    DecoderReset,
    Close,
}

/// A running session's two ends.
pub struct WtHandle {
    pub commands: mpsc::UnboundedSender<WtCommand>,
    pub events: mpsc::UnboundedReceiver<WtEvent>,
}

/// Starts a session on a thread of its own, with its own runtime, so nothing its caller does
/// (a decode, a GStreamer push) can delay a datagram or a timer. The thread ends with the
/// session, after [`WtEvent::Closed`].
pub fn spawn_thread(target: WtTarget, options: WtOptions) -> std::io::Result<WtHandle> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
    let (ev_tx, ev_rx) = mpsc::unbounded_channel();
    std::thread::Builder::new()
        .name("photon-wt-session".into())
        .spawn(move || {
            runtime.block_on(async move {
                let close = run(target, options, &ev_tx, cmd_rx).await;
                let _ = ev_tx.send(WtEvent::Closed(close));
            });
        })?;
    Ok(WtHandle {
        commands: cmd_tx,
        events: ev_rx,
    })
}

/// Starts a session on `runtime`.
pub fn spawn(runtime: &tokio::runtime::Handle, target: WtTarget, options: WtOptions) -> WtHandle {
    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
    let (ev_tx, ev_rx) = mpsc::unbounded_channel();
    runtime.spawn(async move {
        let close = run(target, options, &ev_tx, cmd_rx).await;
        let _ = ev_tx.send(WtEvent::Closed(close));
    });
    WtHandle {
        commands: cmd_tx,
        events: ev_rx,
    }
}

/// How a connect goes: who resolves a host name, the two deadlines, and the pause after a
/// `session_not_ready`.
#[derive(Clone, Copy)]
struct ConnectBy<'a> {
    dns: &'a (dyn DnsResolver + Sync),
    /// [`HANDSHAKE_DEADLINE`]; tests shorten it.
    attempt: Duration,
    /// [`CONNECT_DEADLINE`]; tests shorten it.
    whole: Duration,
    /// [`NOT_READY_RETRY`]; a test makes it longer.
    pause: Duration,
}

const CONNECT_BY: ConnectBy<'static> = ConnectBy {
    dns: &TokioDnsResolver,
    attempt: HANDSHAKE_DEADLINE,
    whole: CONNECT_DEADLINE,
    pause: NOT_READY_RETRY,
};

/// The address of the agent `url` names: its own, or the first one its host name resolves to.
async fn agent_address(url: &str, dns: &(dyn DnsResolver + Sync)) -> Result<SocketAddr, WtClose> {
    let failed = |why: String| WtClose::ConnectFailed(why);
    let url = Url::parse(url).map_err(|e| failed(format!("invalid URL: {e}")))?;
    if url.scheme() != "https" {
        return Err(failed("invalid URL: the scheme is not https".into()));
    }
    let port = url.port().unwrap_or(443);
    match url.host() {
        Some(Host::Ipv4(ip)) => Ok((ip, port).into()),
        Some(Host::Ipv6(ip)) => Ok((ip, port).into()),
        Some(Host::Domain(name)) => dns
            .resolve(&format!("{name}:{port}"))
            .await
            .map_err(|e| failed(format!("cannot resolve domain: {e}")))?
            .ok_or_else(|| failed("cannot resolve domain".into())),
        None => Err(failed("invalid URL: no host".into())),
    }
}

/// The socket for an agent at `agent`: one of its address family. An IPv4 address written as an
/// IPv6 one is reached through a socket for both.
fn bind_for(agent: SocketAddr) -> IpBindConfig {
    match agent {
        SocketAddr::V4(_) => IpBindConfig::InAddrAnyV4,
        SocketAddr::V6(v6) if v6.ip().to_ipv4_mapped().is_some() => IpBindConfig::InAddrAnyDual,
        SocketAddr::V6(_) => IpBindConfig::InAddrAnyV6,
    }
}

/// Gives the connect the address that was found, so that an attempt resolves a name once.
#[derive(Debug)]
struct Found(SocketAddr);

impl DnsResolver for Found {
    fn resolve(&self, _host: &str) -> Pin<Box<dyn DnsLookupFuture>> {
        let agent = self.0;
        Box::pin(async move { Ok(Some(agent)) })
    }
}

fn client_config(target: &WtTarget, agent: SocketAddr) -> Result<ClientConfig, WtClose> {
    let tls = client_tls(&target.cert_hashes, &target.trust).map_err(WtClose::ConnectFailed)?;
    let mut transport = wtransport::quinn::TransportConfig::default();
    // About 380 datagrams make one 1080p PyroWave frame at 200 Mbit/s: leave room for bursts.
    transport.datagram_receive_buffer_size(Some(32 << 20));
    transport.keep_alive_interval(Some(Duration::from_secs(1)));
    transport.max_idle_timeout(Some(
        wtransport::quinn::IdleTimeout::try_from(Duration::from_secs(10)).expect("10 s fits"),
    ));
    Ok(ClientConfig::builder()
        .with_bind_config(bind_for(agent))
        .with_custom_tls_and_transport(tls, transport)
        .dns_resolver(Found(agent))
        .build())
}

struct Control {
    send: wtransport::SendStream,
    recv: wtransport::RecvStream,
    reader: ControlReader,
}

impl Control {
    async fn send(&mut self, msg: &Value) -> Result<(), WtClose> {
        self.send
            .write_all(&frame_control(msg))
            .await
            .map_err(|e| WtClose::Lost(format!("control stream: {e}")))
    }

    /// [`Control::send`] bounded by `deadline`: a write the agent's flow control holds longer
    /// than that is a lost stream.
    async fn send_within(&mut self, msg: &Value, deadline: Duration) -> Result<(), WtClose> {
        match tokio::time::timeout(deadline, self.send(msg)).await {
            Ok(r) => r,
            Err(_) => Err(WtClose::Lost(format!(
                "a control-stream write stalled for {} ms",
                deadline.as_millis()
            ))),
        }
    }

    /// The next control message, reading as needed.
    async fn next(&mut self) -> Result<Value, WtClose> {
        let mut buf = vec![0u8; 16 * 1024];
        loop {
            match self.reader.next_message() {
                Ok(Some(v)) => return Ok(v),
                Ok(None) => {}
                Err(e) => return Err(WtClose::Protocol(e.to_string())),
            }
            match self.recv.read(&mut buf).await {
                Ok(Some(n)) => self.reader.push(&buf[..n]),
                Ok(None) => return Err(WtClose::Lost("the control stream ended".into())),
                Err(e) => return Err(WtClose::Lost(format!("control stream: {e}"))),
            }
        }
    }
}

/// The log's line for a failed connect: no connection, a refused certificate or session, or no
/// `hello_ack` in time. There is none for an agent that answered `hello` with an error or a `bye`,
/// nor for a control stream that broke before the `hello_ack` ([`WtClose::Lost`]).
fn failed_connect_line(close: &WtClose, local_port: Option<u16>) -> Option<String> {
    match (close, local_port) {
        (WtClose::ConnectFailed(_) | WtClose::ConnectTimeout, Some(port)) => Some(format!(
            "photon-webtransport: the connect failed (local port {port})"
        )),
        _ => None,
    }
}

/// Connects and completes `hello`, retrying `session_not_ready`, within `by.whole`.
async fn handshake(
    target: &WtTarget,
    options: &WtOptions,
    by: ConnectBy<'_>,
) -> Result<
    (
        Endpoint<wtransport::endpoint::endpoint_side::Client>,
        wtransport::Connection,
        Control,
        HelloAck,
    ),
    WtClose,
> {
    let hello = Hello {
        token: target.token.clone(),
        session_id: target.session_id.clone(),
        fec: options.fec,
        audio_red: options.audio_red,
        pyrowave: options.pyrowave,
    }
    .to_json();
    let mut retries = 0;
    let end = tokio::time::Instant::now() + by.whole;
    loop {
        let mut endpoint = None;
        let attempt = async {
            let agent = agent_address(&target.url, by.dns).await?;
            let endpoint = endpoint.insert(
                Endpoint::client(client_config(target, agent)?)
                    .map_err(|e| WtClose::ConnectFailed(format!("endpoint: {e}")))?,
            );
            let conn = endpoint
                .connect(target.url.as_str())
                .await
                .map_err(|e| WtClose::ConnectFailed(e.to_string()))?;
            let opening = conn
                .open_bi()
                .await
                .map_err(|e| WtClose::ConnectFailed(format!("control stream: {e}")))?;
            let (send, recv) = opening
                .await
                .map_err(|e| WtClose::ConnectFailed(format!("control stream: {e}")))?;
            let mut control = Control {
                send,
                recv,
                reader: ControlReader::default(),
            };
            control.send(&hello).await?;
            loop {
                let msg = control.next().await?;
                match parse_incoming(&msg).map_err(|e| WtClose::Protocol(e.to_string()))? {
                    Incoming::HelloAck(ack) => return Ok((conn, control, *ack)),
                    Incoming::Error { code, message } => {
                        return Err(WtClose::Refused { code, message });
                    }
                    Incoming::Bye { reason } => return Err(WtClose::Bye { reason }),
                    // Nothing else is sent before hello_ack; ignore anything that is.
                    _ => {}
                }
            }
        };
        let until = end.min(tokio::time::Instant::now() + by.attempt);
        let result = tokio::time::timeout_at(until, attempt).await;
        let failed = |close: WtClose, endpoint: Option<Endpoint<_>>| {
            let port = endpoint.and_then(|e| Some(e.local_addr().ok()?.port()));
            if let Some(line) = failed_connect_line(&close, port) {
                crate::log_line!("{line}");
            }
            Err(close)
        };
        match result {
            Err(_) => return failed(WtClose::ConnectTimeout, endpoint),
            Ok(Ok((conn, control, ack))) => {
                if ack.wt_proto > super::wire::WT_PROTO {
                    return Err(WtClose::Protocol(format!("wt_proto {}", ack.wt_proto)));
                }
                let endpoint = endpoint.expect("the connection came through it");
                return Ok((endpoint, conn, control, ack));
            }
            Ok(Err(WtClose::Refused { code, .. }))
                if code == "session_not_ready" && retries < NOT_READY_RETRIES =>
            {
                retries += 1;
                let retry = tokio::time::Instant::now() + by.pause;
                tokio::time::sleep_until(end.min(retry)).await;
                if tokio::time::Instant::now() >= end {
                    // No time is left for another attempt: the last one's socket is the one to name.
                    return failed(WtClose::ConnectTimeout, endpoint);
                }
            }
            Ok(Err(e)) => return failed(e, endpoint),
        }
    }
}

/// Commands kept while the connection comes up, at most; older ones are dropped.
const MAX_EARLY_COMMANDS: usize = 256;

/// Resolves when the caller closes the session or drops its command sender. Other commands
/// sent before the connection is up are kept in `early`, to apply once it is.
async fn closed_by_caller(
    commands: &mut mpsc::UnboundedReceiver<WtCommand>,
    early: &mut VecDeque<WtCommand>,
) {
    while let Some(cmd) = commands.recv().await {
        if cmd == WtCommand::Close {
            return;
        }
        if early.len() >= MAX_EARLY_COMMANDS {
            early.pop_front();
        }
        early.push_back(cmd);
    }
}

/// Applies a command other than `Close`.
fn apply_command(
    st: &mut State,
    conn: &wtransport::Connection,
    cmd: WtCommand,
    out: &mut Vec<Value>,
) {
    match cmd {
        WtCommand::Close => {}
        WtCommand::InputReliable(event) => out.push(json!({"type": "input", "event": event})),
        WtCommand::InputDatagram(event) => {
            let _ = conn.send_datagram(input_datagram(&event));
        }
        WtCommand::CodecFallback(reason) => {
            let id = st.config.as_ref().map(|c| c.config_id);
            if id.is_some() && st.fallback_sent_for != id {
                st.fallback_sent_for = id;
                out.push(json!({"type": "codec_fallback", "reason": reason}));
            }
        }
        WtCommand::KeyframeRequest(reason) => {
            let decoded = match &st.video {
                Some(Video::Standard(r)) => r.decoded(),
                _ => None,
            };
            out.extend(au_messages(
                vec![AuEvent::KeyframeRequest { reason }],
                decoded,
            ));
        }
        WtCommand::DecoderReset => {
            if let Some(Video::Standard(r)) = &mut st.video {
                r.decoder_reset();
            }
        }
    }
}

/// The video decoder state for the current configuration.
enum Video {
    PyroWave(PyroWaveReceiver),
    Standard(Reassembler),
}

struct State {
    origin: Instant,
    config: Option<HelloAck>,
    video: Option<Video>,
    held: VecDeque<(Instant, Vec<u8>)>,
    feedback: FeedbackRecorder,
    audio: AudioDeduper,
    stats: WtStats,
    rtt: Duration,
    fallback_sent_for: Option<u8>,
    options: WtOptions,
    last_rx: Instant,
}

impl State {
    fn new(options: WtOptions, rtt: Duration, now: Instant) -> Self {
        State {
            origin: now,
            config: None,
            video: None,
            held: VecDeque::new(),
            feedback: FeedbackRecorder::new(now),
            audio: AudioDeduper::default(),
            stats: WtStats::default(),
            rtt,
            fallback_sent_for: None,
            options,
            last_rx: now,
        }
    }

    fn ms(&self, t: Instant) -> f64 {
        t.duration_since(self.origin).as_secs_f64() * 1000.0
    }

    /// Applies a `hello_ack`: a new decoder state when the configuration changed. A repeated
    /// `config_id` whose video differs (new dimensions, say) is a change too: keeping the old
    /// receiver would lay the new frames out on the old block grid.
    fn configure(&mut self, ack: &HelloAck) -> Result<(), WtClose> {
        let same = self
            .config
            .as_ref()
            .is_some_and(|c| c.config_id == ack.config_id && c.video == ack.video);
        // The `hello` said whether this client decodes PyroWave. A configuration naming it
        // anyway, at the start or on a switch, gets no receiver.
        if ack.is_pyrowave() && !self.options.pyrowave {
            return Err(WtClose::Protocol("PyroWave was not offered".into()));
        }
        if !same {
            self.video = Some(if ack.is_pyrowave() {
                let header = pyrowave_header(ack)?;
                if u64::from(header.width) * u64::from(header.height) > self.options.max_pixels {
                    return Err(WtClose::Protocol(
                        "a PyroWave stream larger than negotiated".into(),
                    ));
                }
                Video::PyroWave(
                    PyroWaveReceiver::new(ack.config_id, header, ack.video.fps)
                        .map_err(|e| WtClose::Protocol(e.to_string()))?,
                )
            } else {
                let mut r = Reassembler::default();
                r.set_rtt(self.rtt);
                Video::Standard(r)
            });
        }
        self.config = Some(ack.clone());
        Ok(())
    }
}

/// The PyroWave configuration a `hello_ack` names (`description_b64`, the 24-byte `PWV1Header`).
pub fn pyrowave_header(ack: &HelloAck) -> Result<SequenceHeader, WtClose> {
    use base64::Engine;
    let b64 =
        ack.video.description_b64.as_deref().ok_or_else(|| {
            WtClose::Protocol("a PyroWave hello_ack without description_b64".into())
        })?;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(b64)
        .map_err(|e| WtClose::Protocol(format!("description_b64: {e}")))?;
    let header = SequenceHeader::from_pwv1(&bytes).map_err(|e| WtClose::Protocol(e.to_string()))?;
    if header.width != ack.video.width || header.height != ack.video.height {
        return Err(WtClose::Protocol(
            "the PWV1 header disagrees with hello_ack.video".into(),
        ));
    }
    Ok(header)
}

/// Runs one connection to its end.
pub async fn run(
    target: WtTarget,
    options: WtOptions,
    events: &mpsc::UnboundedSender<WtEvent>,
    commands: mpsc::UnboundedReceiver<WtCommand>,
) -> WtClose {
    run_with(target, options, events, commands, CONNECT_BY).await
}

/// [`run`], with the way to connect as a parameter.
async fn run_with(
    target: WtTarget,
    options: WtOptions,
    events: &mpsc::UnboundedSender<WtEvent>,
    mut commands: mpsc::UnboundedReceiver<WtCommand>,
    by: ConnectBy<'_>,
) -> WtClose {
    // A close asked for during the handshake ends it at once: each attempt can take the whole
    // 10 s deadline, and `session_not_ready` retries several. The whole connect, retries
    // included, is bounded by `by.whole` (spec §4), so a fallback never waits longer.
    let mut early = VecDeque::new();
    let handshake = tokio::select! {
        r = handshake(&target, &options, by) => r,
        () = closed_by_caller(&mut commands, &mut early) => return WtClose::ClientClosed,
    };
    let (_endpoint, conn, mut control, ack) = match handshake {
        Ok(v) => v,
        Err(e) => return e,
    };
    let now = Instant::now();
    let mut st = State::new(options, conn.rtt(), now);
    if let Err(e) = st.configure(&ack) {
        return e;
    }
    let _ = events.send(WtEvent::Configured(Box::new(ack)));

    let mut out: Vec<Value> = Vec::new();
    if let Some(Video::Standard(r)) = &mut st.video {
        out.extend(au_messages(r.startup(now), r.decoded()));
    }
    for cmd in early {
        apply_command(&mut st, &conn, cmd, &mut out);
    }

    let mut tick = tokio::time::interval(TICK);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut next_ping = now;
    let mut next_stats = now + Duration::from_secs(1);
    let mut ping_id: u64 = 0;
    let mut read_buf = vec![0u8; 16 * 1024];

    let close = loop {
        // Each write is bounded: an agent that stops granting stream credit must not hold this
        // loop (and with it `Close`, the silence check and the caller's stop) for ever.
        for msg in out.drain(..) {
            if let Err(e) = control.send_within(&msg, CONTROL_WRITE_DEADLINE).await {
                conn.close(wtransport::VarInt::from_u32(0), b"control stream stalled");
                return e;
            }
        }
        tokio::select! {
            dgram = conn.receive_datagram() => match dgram {
                Ok(d) => {
                    let now = Instant::now();
                    st.last_rx = now;
                    handle_datagram(&mut st, d.payload().to_vec(), now, events, &mut out);
                }
                Err(e) => break WtClose::Lost(format!("connection: {e}")),
            },
            read = control.recv.read(&mut read_buf) => match read {
                Ok(Some(n)) => {
                    control.reader.push(&read_buf[..n]);
                    let mut closed = None;
                    loop {
                        match control.reader.next_message() {
                            Ok(Some(msg)) => {
                                if let Some(c) = handle_control(&mut st, &msg, events, &mut out) {
                                    closed = Some(c);
                                    break;
                                }
                            }
                            Ok(None) => break,
                            Err(e) => { closed = Some(WtClose::Protocol(e.to_string())); break; }
                        }
                    }
                    if let Some(c) = closed {
                        if matches!(c, WtClose::Protocol(_)) {
                            conn.close(wtransport::VarInt::from_u32(4400), b"protocol");
                        }
                        break c;
                    }
                }
                Ok(None) => break WtClose::Lost("the control stream ended".into()),
                Err(e) => break WtClose::Lost(format!("control stream: {e}")),
            },
            cmd = commands.recv() => match cmd {
                None | Some(WtCommand::Close) => {
                    let bye = json!({"type": "bye", "reason": "client_closed"});
                    let _ = control.send_within(&bye, BYE_FLUSH).await;
                    // Let the bye reach the agent before the close does (web BYE_FLUSH_MS).
                    tokio::time::sleep(BYE_FLUSH).await;
                    conn.close(wtransport::VarInt::from_u32(0), b"");
                    break WtClose::ClientClosed;
                }
                Some(cmd) => apply_command(&mut st, &conn, cmd, &mut out),
            },
            _ = tick.tick() => {
                let now = Instant::now();
                if now.duration_since(st.last_rx) >= SILENCE_LOST {
                    break WtClose::Lost("no media for 5 s".into());
                }
                st.rtt = conn.rtt();
                timers(&mut st, now, events, &mut out);
                if now >= next_ping {
                    next_ping = now + PING_INTERVAL;
                    ping_id += 1;
                    out.push(json!({"type": "ping", "id": ping_id, "tc": st.ms(now)}));
                }
                if now >= next_stats {
                    next_stats = now + Duration::from_secs(1);
                    st.stats.rtt_ms = st.rtt.as_secs_f64() * 1000.0;
                    if let Some(Video::PyroWave(rx)) = &st.video { st.stats.pyrowave = rx.counters; }
                    if let Some(Video::Standard(r)) = &st.video { st.stats.access_units = r.counters; }
                    st.stats.audio_recovered_by_copy = st.audio.recovered_by_copy;
                    let _ = events.send(WtEvent::Stats(st.stats));
                }
            },
        }
    };
    close
}

/// Control messages for reassembly events; `Decode` goes to the caller separately.
fn au_messages(events: Vec<AuEvent>, decoded: Option<u16>) -> Vec<Value> {
    events
        .into_iter()
        .filter_map(|e| match e {
            AuEvent::Nack { frame_seq, frags } => Some(json!({
                "type": "nack", "frame_seq": frame_seq,
                "frags": frags.iter().map(|(a, b)| json!([a, b])).collect::<Vec<_>>(),
            })),
            AuEvent::KeyframeRequest { reason } => {
                let mut m = json!({"type": "keyframe_request", "reason": reason});
                if let Some(d) = decoded {
                    m["decoded"] = json!(d);
                }
                Some(m)
            }
            AuEvent::Decode(_) => None,
        })
        .collect()
}

fn deliver_au(
    r: &mut Reassembler,
    evs: Vec<AuEvent>,
    events: &mpsc::UnboundedSender<WtEvent>,
    out: &mut Vec<Value>,
) {
    let decoded = r.decoded();
    for e in &evs {
        if let AuEvent::Decode(au) = e {
            let _ = events.send(WtEvent::AccessUnit(au.clone()));
        }
    }
    out.extend(au_messages(evs, decoded));
}

fn handle_video(
    st: &mut State,
    d: &[u8],
    now: Instant,
    events: &mpsc::UnboundedSender<WtEvent>,
    out: &mut Vec<Value>,
) {
    let Some((h, payload)) = VideoHeader::parse(d) else {
        return;
    };
    let Some(current) = st.config.as_ref().map(|c| c.config_id) else {
        return;
    };
    if h.config_id != current {
        if after8(h.config_id, current) && st.held.len() < MAX_HELD_DATAGRAMS {
            st.held.push_back((now, d.to_vec()));
            st.stats.held_unknown_config += 1;
        }
        return; // an older configuration's frame is dropped
    }
    match &mut st.video {
        Some(Video::PyroWave(rx)) => {
            let frames = rx.push(&h, payload, now);
            deliver_frames(&st.options.frame_slot, frames, events);
        }
        Some(Video::Standard(r)) => {
            let evs = r.push_fragment(&h, payload, now);
            deliver_au(r, evs, events, out);
        }
        None => {}
    }
}

fn handle_datagram(
    st: &mut State,
    d: Vec<u8>,
    now: Instant,
    events: &mpsc::UnboundedSender<WtEvent>,
    out: &mut Vec<Value>,
) {
    st.stats.datagrams += 1;
    st.stats.bytes += d.len() as u64;
    if let Some(seq) = pkt_seq(&d) {
        st.feedback.record(seq, d.len(), now);
    }
    match d.first() {
        Some(&CH_VIDEO) => handle_video(st, &d, now, events, out),
        Some(&(CH_AUDIO | CH_AUDIO_RED)) => {
            if let Some((h, opus)) = AudioHeader::parse(&d) {
                if let Some(p) = st.audio.accept(&h, opus) {
                    st.stats.audio_packets += 1;
                    let _ = events.send(WtEvent::Audio(p));
                }
            }
        }
        Some(&CH_FEC) => {
            if let (Some((h, payload)), Some(Video::Standard(r))) =
                (FecHeader::parse(&d), &mut st.video)
            {
                let evs = r.push_fec(&h, payload, now);
                deliver_au(r, evs, events, out);
            }
        }
        // The probe byte (0x00) and unknown channels are dropped.
        _ => {}
    }
}

fn handle_control(
    st: &mut State,
    msg: &Value,
    events: &mpsc::UnboundedSender<WtEvent>,
    out: &mut Vec<Value>,
) -> Option<WtClose> {
    let now = Instant::now();
    match parse_incoming(msg) {
        Err(e) => Some(WtClose::Protocol(e.to_string())),
        Ok(Incoming::HelloAck(ack)) => {
            if let Err(e) = st.configure(&ack) {
                return Some(e);
            }
            let id = ack.config_id;
            let _ = events.send(WtEvent::Configured(ack));
            // Frames that overtook this hello_ack are decoded under it now.
            let held: Vec<_> = std::mem::take(&mut st.held).into_iter().collect();
            for (t, d) in held {
                if d.get(6) == Some(&id) {
                    handle_video(st, &d, now, events, out);
                } else if d.get(6).is_some_and(|&c| after8(c, id))
                    && now.duration_since(t) < UNKNOWN_CONFIG_HOLD
                {
                    st.held.push_back((t, d));
                }
            }
            if let Some(Video::Standard(r)) = &mut st.video {
                out.extend(au_messages(r.startup(now), r.decoded()));
            }
            None
        }
        Ok(Incoming::Error { code, message }) => Some(WtClose::Refused { code, message }),
        Ok(Incoming::Bye { reason }) => Some(WtClose::Bye { reason }),
        Ok(Incoming::Ping { id, ts, tw }) => {
            out.push(json!({"type": "pong", "id": id, "ts": ts, "tw": tw, "tc": st.ms(now)}));
            None
        }
        Ok(Incoming::Pong { tc, tw, .. }) => {
            // `tc` is the agent's echo of ours, but nothing stops it from being absurd: a value
            // no `Duration` holds is dropped rather than allowed to panic the session.
            let rtt_ms = (st.ms(now) - tc).max(0.0);
            if let Ok(rtt) = Duration::try_from_secs_f64(rtt_ms / 1000.0) {
                let _ = events.send(WtEvent::Pong {
                    rtt,
                    tc_ms: tc,
                    tw_ms: tw,
                });
            }
            None
        }
        Ok(Incoming::NackMiss { frame_seq, .. }) => {
            if let Some(Video::Standard(r)) = &mut st.video {
                let evs = r.nack_miss(frame_seq, now);
                deliver_au(r, evs, events, out);
            }
            None
        }
        Ok(Incoming::Unknown(_)) => None,
    }
}

fn timers(
    st: &mut State,
    now: Instant,
    events: &mpsc::UnboundedSender<WtEvent>,
    out: &mut Vec<Value>,
) {
    let rtt = st.rtt;
    let decoded = match &mut st.video {
        Some(Video::PyroWave(rx)) => {
            let frames = rx.poll(now);
            deliver_frames(&st.options.frame_slot, frames, events);
            None
        }
        Some(Video::Standard(r)) => {
            r.set_rtt(rtt);
            let evs = r.tick(now);
            deliver_au(r, evs, events, out);
            r.decoded()
        }
        None => None,
    };
    // Frames held past 1 s for a hello_ack that never came are dropped; a standard-codec stream
    // then needs a keyframe (§Hello ack).
    let before = st.held.len();
    st.held
        .retain(|(t, _)| now.duration_since(*t) < UNKNOWN_CONFIG_HOLD);
    if st.held.len() < before && matches!(st.video, Some(Video::Standard(_))) {
        out.extend(au_messages(
            vec![AuEvent::KeyframeRequest {
                reason: "decode_error",
            }],
            decoded,
        ));
    }
    if let Some(msg) = st.feedback.build(now, decoded) {
        out.push(msg);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn closes_map_onto_the_contracts_fallback_reasons() {
        let refused = |c: &str| WtClose::Refused {
            code: c.into(),
            message: None,
        };
        assert_eq!(refused("session_ended").fallback_reason(), None);
        assert_eq!(
            refused("auth_failed").fallback_reason(),
            Some("auth_failed")
        );
        assert_eq!(refused("something_new").fallback_reason(), Some("internal"));
        assert_eq!(
            WtClose::Bye {
                reason: "taken_over".into()
            }
            .fallback_reason(),
            None
        );
        assert_eq!(
            WtClose::ConnectTimeout.fallback_reason(),
            Some("connect_timeout")
        );
        assert_eq!(
            WtClose::Lost("x".into()).fallback_reason(),
            Some("stream_lost")
        );
        assert_eq!(WtClose::ClientClosed.fallback_reason(), None);
    }

    fn ack(config_id: u8, width: u32, height: u32) -> HelloAck {
        use base64::Engine;
        let file = crate::pyrowave::fixtures::read("detail_320x192_hi.pwv1");
        let mut header = file[..24].to_vec();
        if (width, height) != (320, 192) {
            let file = crate::pyrowave::fixtures::read("detail_200x114_hi.pwv1");
            header = file[..24].to_vec();
        }
        serde_json::from_value(json!({
            "wt_proto": 1,
            "config_id": config_id,
            "video": {
                "codec": "pyrowave",
                "description_b64": base64::engine::general_purpose::STANDARD.encode(header),
                "width": width,
                "height": height,
                "fps": 60,
            },
        }))
        .unwrap()
    }

    fn pyrowave_offered() -> WtOptions {
        WtOptions {
            pyrowave: true,
            ..WtOptions::default()
        }
    }

    /// A `hello_ack` naming PyroWave is taken only by a session whose `hello` offered it, as the
    /// first configuration or as a switch from a standard codec.
    #[test]
    fn pyrowave_is_configured_only_when_it_was_offered() {
        let now = Instant::now();
        let standard: HelloAck = serde_json::from_value(json!({
            "wt_proto": 1,
            "config_id": 1,
            "video": {"codec": "h264", "description_b64": "AWQAKv/hAAA=", "width": 320,
                      "height": 192, "fps": 60},
        }))
        .unwrap();
        for first in [None, Some(&standard)] {
            let mut st = State::new(WtOptions::default(), Duration::from_millis(5), now);
            if let Some(first) = first {
                st.configure(first).unwrap();
            }
            assert_eq!(
                st.configure(&ack(3, 320, 192)).unwrap_err(),
                WtClose::Protocol("PyroWave was not offered".into())
            );
            assert!(
                !matches!(st.video, Some(Video::PyroWave(_))),
                "no PyroWave receiver was built"
            );
            assert_ne!(st.config.as_ref().map(|c| c.config_id), Some(3));

            let mut st = State::new(pyrowave_offered(), Duration::from_millis(5), now);
            if let Some(first) = first {
                st.configure(first).unwrap();
            }
            st.configure(&ack(3, 320, 192)).unwrap();
            assert!(matches!(st.video, Some(Video::PyroWave(_))));
        }
    }

    fn layout_of(st: &State) -> (u32, u32) {
        match &st.video {
            Some(Video::PyroWave(rx)) => (rx.layout().width, rx.layout().height),
            _ => panic!("not PyroWave"),
        }
    }

    /// A `hello_ack` that keeps its `config_id` but changes the video rebuilds the receiver; one
    /// that repeats the configuration exactly keeps it.
    #[test]
    fn a_repeated_config_id_with_new_dimensions_reconfigures() {
        let now = Instant::now();
        let mut st = State::new(pyrowave_offered(), Duration::from_millis(5), now);
        st.configure(&ack(3, 320, 192)).unwrap();
        assert_eq!(layout_of(&st), (320, 192));
        if let Some(Video::PyroWave(rx)) = &mut st.video {
            rx.counters.datagrams = 7;
        }
        st.configure(&ack(3, 320, 192)).unwrap();
        let Some(Video::PyroWave(rx)) = &st.video else {
            panic!()
        };
        assert_eq!(
            rx.counters.datagrams, 7,
            "the same configuration keeps its receiver"
        );
        st.configure(&ack(3, 200, 114)).unwrap();
        assert_eq!(layout_of(&st), (200, 114));
    }

    #[test]
    fn the_frame_slot_keeps_the_newest_two() {
        let slot = FrameSlot::default();
        let frame = |seq: u16| ReadyFrame {
            config_id: 0,
            frame_seq: seq,
            ts_90khz: 0,
            capture_us: 0,
            upload: Default::default(),
            complete: true,
            first_arrival: Instant::now(),
        };
        for seq in 0..5 {
            slot.push(frame(seq));
        }
        assert_eq!(slot.replaced(), 3);
        assert_eq!(slot.take().map(|f| f.frame_seq), Some(3));
        assert_eq!(slot.take().map(|f| f.frame_seq), Some(4));
        assert!(slot.take().is_none());
        // A push before anyone waits is not lost.
        slot.push(frame(9));
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            tokio::time::timeout(Duration::from_secs(1), slot.ready())
                .await
                .expect("the stored wake");
        });
    }

    /// `session_not_ready` retries are bounded by the overall connect deadline (spec §4), not
    /// only by their count: an agent that never becomes ready times the connect out.
    #[cfg(feature = "webtransport-agent")]
    #[test]
    fn the_connect_deadline_bounds_session_not_ready_retries() {
        use crate::webtransport::agent::{self, AgentScript, AgentVideo};
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let mut script = AgentScript::new(
            "t",
            "s",
            AgentVideo::Standard {
                codec: "h264".into(),
                frames: vec![vec![0; 100]],
                width: 320,
                height: 192,
            },
        );
        script.not_ready = u32::MAX;
        let agent = agent::start(rt.handle(), script, 0).unwrap();
        let target = WtTarget {
            url: agent.url(),
            token: "t".into(),
            session_id: "s".into(),
            cert_hashes: vec![agent.cert_sha256],
            trust: TrustPolicy::default(),
        };
        let (ev_tx, _ev_rx) = mpsc::unbounded_channel();
        let (_cmd_tx, cmd_rx) = mpsc::unbounded_channel();
        let started = Instant::now();
        let deadline = Duration::from_millis(1500);
        let close = rt.block_on(run_with(
            target,
            WtOptions::default(),
            &ev_tx,
            cmd_rx,
            ConnectBy {
                whole: deadline,
                ..CONNECT_BY
            },
        ));
        assert_eq!(close, WtClose::ConnectTimeout);
        assert_eq!(close.fallback_reason(), Some("connect_timeout"));
        let took = started.elapsed();
        assert!(
            took >= deadline && took < deadline + Duration::from_millis(500),
            "{took:?}"
        );
        assert!(
            agent.log().hellos.len() > 1,
            "it retried before the deadline"
        );
    }

    /// A resolver for one name: it answers with `address`, or, without one, never.
    #[derive(Debug, Default)]
    struct Names {
        address: Option<SocketAddr>,
        asked: Mutex<Vec<String>>,
    }

    impl DnsResolver for Names {
        fn resolve(&self, host: &str) -> Pin<Box<dyn DnsLookupFuture>> {
            self.asked.lock().unwrap().push(host.into());
            match self.address {
                Some(address) => Box::pin(async move { Ok(Some(address)) }),
                None => Box::pin(std::future::pending()),
            }
        }
    }

    fn target_at(url: &str) -> WtTarget {
        WtTarget {
            url: url.into(),
            token: "t".into(),
            session_id: "s".into(),
            cert_hashes: vec![[1; 32]],
            trust: TrustPolicy::default(),
        }
    }

    fn one_thread() -> tokio::runtime::Runtime {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
    }

    /// Whether this machine has `at`, an IPv6 address. Some containers have none: then a line that
    /// cargo does not hide says that the half of a test which needs it is left out.
    fn has_ipv6(at: &str) -> bool {
        let has = std::net::UdpSocket::bind((at, 0)).is_ok();
        if !has {
            crate::log_line!("SKIPPED: this machine has no {at}, so the IPv6 half is not tested");
        }
        has
    }

    #[test]
    fn the_url_gives_the_agents_address() {
        let rt = one_thread();
        let names = Names {
            address: Some("198.51.100.7:4433".parse().unwrap()),
            ..Names::default()
        };
        let address = |url: &str| rt.block_on(agent_address(url, &names));
        for (url, at) in [
            ("https://192.0.2.10:4433/wt", "192.0.2.10:4433"),
            ("https://192.0.2.10/wt", "192.0.2.10:443"),
            ("https://[2001:db8::1]:4433/wt", "[2001:db8::1]:4433"),
        ] {
            assert_eq!(address(url), Ok(at.parse().unwrap()), "{url}");
        }
        assert!(names.asked.lock().unwrap().is_empty(), "nothing to resolve");
        let found = address("https://agent.example:4433/wt/host-a");
        assert_eq!(found, Ok("198.51.100.7:4433".parse().unwrap()));
        assert_eq!(*names.asked.lock().unwrap(), ["agent.example:4433"]);

        // A name may lead to an interface, which the connect needs too.
        let link: SocketAddr =
            std::net::SocketAddrV6::new("fe80::1".parse().unwrap(), 4433, 0, 7).into();
        let names = Names {
            address: Some(link),
            ..Names::default()
        };
        let found = rt.block_on(agent_address("https://agent.example:4433/wt", &names));
        assert_eq!(found, Ok(link));
        let handed_on = rt.block_on(Found(link).resolve("agent.example:4433"));
        assert_eq!(handed_on.unwrap(), Some(link));
    }

    /// A URL cannot name an interface, and the media connection is https only. Neither gets as far
    /// as a resolver or a socket.
    #[test]
    fn a_url_without_a_usable_address_is_a_failed_connect() {
        let rt = one_thread();
        let names = Names::default();
        let by = ConnectBy {
            dns: &names,
            ..CONNECT_BY
        };
        for url in [
            "https://[fe80::1%en0]:4433/wt",
            "https://[fe80::1%25en0]:4433/wt",
            "http://agent.example:4433/wt",
            "agent.example",
        ] {
            let close = rt.block_on(handshake(&target_at(url), &WtOptions::default(), by));
            let close = close.err().expect("no connection");
            assert!(
                matches!(&close, WtClose::ConnectFailed(why) if why.starts_with("invalid URL: ")),
                "{url}: {close:?}"
            );
        }
        assert!(names.asked.lock().unwrap().is_empty());
    }

    #[test]
    fn the_socket_is_of_the_family_of_the_agents_address() {
        let rt = one_thread();
        let _guard = rt.enter();
        for (agent, bind, local) in [
            ("192.0.2.10:4433", "InAddrAnyV4", "0.0.0.0"),
            ("[2001:db8::1]:4433", "InAddrAnyV6", "::"),
            ("[::ffff:192.0.2.10]:4433", "InAddrAnyDual", "::"),
        ] {
            let agent: SocketAddr = agent.parse().unwrap();
            assert_eq!(format!("{:?}", bind_for(agent)), bind, "{agent}");
            if agent.is_ipv6() && !has_ipv6("::") {
                continue;
            }
            let config = client_config(&target_at("https://agent.example/wt"), agent).unwrap();
            let endpoint = Endpoint::client(config).unwrap();
            let ip = endpoint.local_addr().unwrap().ip();
            assert_eq!(ip.to_string(), local, "{agent}");
        }
    }

    /// An agent on either family is reached by its address and by a name, which is resolved once for
    /// each attempt.
    #[cfg(feature = "webtransport-agent")]
    #[test]
    fn an_agent_is_reached_by_address_and_by_name() {
        use crate::webtransport::agent::{self, AgentScript, AgentVideo};
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        for ip in ["127.0.0.1", "::1"] {
            if ip == "::1" && !has_ipv6(ip) {
                continue;
            }
            let video = AgentVideo::Standard {
                codec: "h264".into(),
                frames: vec![vec![0; 100]],
                width: 320,
                height: 192,
            };
            let at = SocketAddr::new(ip.parse().unwrap(), 0);
            let mut script = AgentScript::new("t", "s", video);
            // The first `hello` is asked to come again.
            script.not_ready = 1;
            let agent = agent::start_at(rt.handle(), script, at).unwrap();
            let named = format!("https://agent.example:{}/wt", agent.addr.port());
            for (url, lookups) in [(named, 2), (agent.url(), 0)] {
                let names = Names {
                    address: Some(agent.addr),
                    ..Names::default()
                };
                let target = WtTarget {
                    cert_hashes: vec![agent.cert_sha256],
                    ..target_at(&url)
                };
                let by = ConnectBy {
                    dns: &names,
                    ..CONNECT_BY
                };
                let options = WtOptions::default();
                let (endpoint, _conn, _control, ack) = rt
                    .block_on(handshake(&target, &options, by))
                    .unwrap_or_else(|close| panic!("{url}: {close:?}"));
                assert_eq!(ack.video.codec, "h264");
                assert_eq!(
                    endpoint.local_addr().unwrap().is_ipv4(),
                    agent.addr.is_ipv4()
                );
                assert_eq!(names.asked.lock().unwrap().len(), lookups, "{url}");
            }
        }
    }

    /// Without hashes the server's trust rules get the URL's name, whatever address it leads to: an
    /// authority that the player pinned vouches for that name only.
    #[cfg(feature = "webtransport-agent")]
    #[test]
    fn the_certificate_is_checked_for_the_urls_name() {
        use crate::media_candidate::ServerPin;
        use crate::webtransport::agent::{self, AgentScript, AgentVideo};
        use wtransport::tls::{Certificate, CertificateChain, PrivateKey};
        // An authority of the player's own, and what it issued for one name.
        let key = || rcgen::KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256).unwrap();
        let mut ca = rcgen::CertificateParams::new(Vec::new()).unwrap();
        ca.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
        ca.distinguished_name
            .push(rcgen::DnType::CommonName, "Photon Test CA");
        let ca_key = key();
        let ca_der = ca.self_signed(&ca_key).unwrap().der().to_vec();
        let leaf_key = key();
        let leaf = rcgen::CertificateParams::new(vec!["agent.example".into()])
            .unwrap()
            .signed_by(&leaf_key, &rcgen::Issuer::new(ca, ca_key))
            .unwrap()
            .der()
            .to_vec();
        let hash = crate::tls_pin::fingerprint(&leaf);
        let shown = wtransport::Identity::new(
            CertificateChain::single(Certificate::from_der(leaf).unwrap()),
            PrivateKey::from_der_pkcs8(leaf_key.serialize_der()),
        );

        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let video = AgentVideo::Standard {
            codec: "h264".into(),
            frames: vec![vec![0; 100]],
            width: 320,
            height: 192,
        };
        let script = AgentScript::new("t", "s", video);
        let at = "127.0.0.1:0".parse().unwrap();
        let agent = agent::start_as(rt.handle(), script, at, (shown, hash)).unwrap();
        let connect = |name: &str| {
            let names = Names {
                address: Some(agent.addr),
                ..Names::default()
            };
            let target = WtTarget {
                cert_hashes: Vec::new(),
                trust: TrustPolicy {
                    pin: ServerPin::Ca {
                        der: ca_der.clone(),
                    },
                    ..TrustPolicy::default()
                },
                ..target_at(&format!("https://{name}:{}/wt", agent.addr.port()))
            };
            let by = ConnectBy {
                dns: &names,
                ..CONNECT_BY
            };
            let connected = rt.block_on(handshake(&target, &WtOptions::default(), by));
            connected.map(|_| ())
        };
        assert_eq!(connect("agent.example"), Ok(()));
        let refused = connect("other.example");
        assert!(
            matches!(&refused, Err(WtClose::ConnectFailed(why)) if why.contains("certificate")),
            "{refused:?}"
        );
    }

    /// A name that is not resolved uses up the attempt's time, and a close ends the wait at once.
    #[test]
    fn finding_the_address_is_part_of_the_connect() {
        let rt = one_thread();
        let names = Names::default();
        let target = target_at("https://agent.example:4433/wt");
        let attempt = Duration::from_millis(300);
        let by = ConnectBy {
            dns: &names,
            attempt,
            ..CONNECT_BY
        };
        let started = Instant::now();
        let close = rt.block_on(handshake(&target, &WtOptions::default(), by));
        assert_eq!(close.err(), Some(WtClose::ConnectTimeout));
        let took = started.elapsed();
        assert!(
            took >= attempt && took < attempt + Duration::from_secs(2),
            "{took:?}"
        );

        let by = ConnectBy {
            dns: &names,
            ..CONNECT_BY
        };
        let (events, _) = mpsc::unbounded_channel();
        let (commands, received) = mpsc::unbounded_channel();
        let started = Instant::now();
        let close = rt.block_on(async {
            let run = run_with(target, WtOptions::default(), &events, received, by);
            let close = async {
                tokio::time::sleep(Duration::from_millis(100)).await;
                commands.send(WtCommand::Close).unwrap();
            };
            tokio::join!(run, close).0
        });
        assert_eq!(close, WtClose::ClientClosed);
        assert!(started.elapsed() < Duration::from_secs(2));
        assert_eq!(names.asked.lock().unwrap().len(), 2, "both were waiting");
    }

    #[test]
    fn a_failed_connect_is_logged_with_its_local_port() {
        for close in [WtClose::ConnectTimeout, WtClose::ConnectFailed("x".into())] {
            assert_eq!(
                failed_connect_line(&close, Some(50123)).as_deref(),
                Some("photon-webtransport: the connect failed (local port 50123)")
            );
            assert_eq!(failed_connect_line(&close, None), None, "no socket yet");
        }
        let answered = WtClose::Refused {
            code: "auth_failed".into(),
            message: None,
        };
        assert_eq!(failed_connect_line(&answered, Some(50123)), None);
    }

    /// Set in the child process that `a_failed_connect_writes_one_line` starts.
    const CHILD: &str = "PHOTON_FAILED_CONNECT_CHILD";

    /// Each failed connect is one line in the log, whichever of the two deadlines ended it. The log
    /// is stderr, so a second process of this test program connects, and this one counts.
    #[test]
    fn a_failed_connect_writes_one_line() {
        if let Ok(ends) = std::env::var(CHILD) {
            let silent = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
            let url = format!("https://{}/wt", silent.local_addr().unwrap());
            let soon = Duration::from_millis(200);
            let by = match ends.as_str() {
                "attempt" => ConnectBy {
                    attempt: soon,
                    ..CONNECT_BY
                },
                _ => ConnectBy {
                    whole: soon,
                    ..CONNECT_BY
                },
            };
            let target = target_at(&url);
            let started = Instant::now();
            let close = one_thread().block_on(handshake(&target, &WtOptions::default(), by));
            assert_eq!(close.err(), Some(WtClose::ConnectTimeout));
            assert!(
                started.elapsed() < HANDSHAKE_DEADLINE / 2,
                "the shorter one"
            );
            return;
        }
        for ends in ["attempt", "whole"] {
            let log = log_of_a_child("a_failed_connect_writes_one_line", ends);
            assert_eq!(failed_ports(&log).len(), 1, "{ends}: {log}");
        }
    }

    /// What this program logs when it runs `test` alone, with [`CHILD`] set to `value`.
    fn log_of_a_child(test: &str, value: &str) -> String {
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .arg(format!("webtransport::session::tests::{test}"))
            .args(["--exact", "--nocapture"])
            .env(CHILD, value)
            .output()
            .unwrap();
        let log = String::from_utf8_lossy(&out.stderr).into_owned();
        assert!(out.status.success(), "{value}: {log}");
        log
    }

    /// The local ports in the log's lines about failed connects.
    fn failed_ports(log: &str) -> Vec<&str> {
        log.lines()
            .filter_map(|l| l.strip_prefix("photon-webtransport: the connect failed (local port "))
            .filter_map(|l| l.strip_suffix(")"))
            .collect()
    }

    /// The whole connect's time runs out in the pause after a `session_not_ready`: no attempt
    /// begins any more, and the one line names the socket of the last one.
    #[cfg(feature = "webtransport-agent")]
    #[test]
    fn a_connect_that_ends_in_a_pause_begins_no_other_attempt() {
        use crate::webtransport::agent::{self, AgentScript, AgentVideo};
        if std::env::var_os(CHILD).is_none() {
            let log = log_of_a_child(
                "a_connect_that_ends_in_a_pause_begins_no_other_attempt",
                "pause",
            );
            let ports = failed_ports(&log);
            assert_eq!(ports.len(), 1, "{log}");
            let seen = log.lines().find_map(|l| l.strip_prefix("the agent saw "));
            assert_eq!(Some(ports[0]), seen, "{log}");
            return;
        }
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let video = AgentVideo::Standard {
            codec: "h264".into(),
            frames: vec![vec![0; 100]],
            width: 320,
            height: 192,
        };
        let mut script = AgentScript::new("t", "s", video);
        script.not_ready = u32::MAX;
        let agent = agent::start(rt.handle(), script, 0).unwrap();
        let names = Names {
            address: Some(agent.addr),
            ..Names::default()
        };
        let target = WtTarget {
            cert_hashes: vec![agent.cert_sha256],
            ..target_at(&format!("https://agent.example:{}/wt", agent.addr.port()))
        };
        // Time enough for the first attempt on a busy machine, and a pause that outlasts the rest.
        let by = ConnectBy {
            dns: &names,
            whole: Duration::from_secs(2),
            pause: Duration::from_secs(60),
            ..CONNECT_BY
        };
        let started = Instant::now();
        let close = rt.block_on(handshake(&target, &WtOptions::default(), by));
        assert_eq!(close.err(), Some(WtClose::ConnectTimeout));
        assert!(started.elapsed() >= by.whole);
        assert_eq!(names.asked.lock().unwrap().len(), 1, "one attempt");
        let log = agent.log();
        assert_eq!(log.clients.len(), 1);
        crate::log_line!("the agent saw {}", log.clients[0].port());
    }

    /// A pong whose `tc` no `Duration` can hold is dropped, not a panic.
    #[test]
    fn an_absurd_pong_is_dropped() {
        let now = Instant::now();
        let mut st = State::new(WtOptions::default(), Duration::from_millis(5), now);
        let (tx, mut rx) = mpsc::unbounded_channel();
        let mut out = Vec::new();
        for tc in [-1e300, -f64::MAX] {
            let msg = json!({"type": "pong", "id": 1, "tc": tc, "tw": 0.0});
            assert_eq!(handle_control(&mut st, &msg, &tx, &mut out), None);
        }
        assert!(
            rx.try_recv().is_err(),
            "an absurd round trip is not reported"
        );
        // An ordinary pong still is.
        let msg = json!({"type": "pong", "id": 2, "tc": st.ms(Instant::now()), "tw": 0.0});
        assert_eq!(handle_control(&mut st, &msg, &tx, &mut out), None);
        assert!(matches!(rx.try_recv(), Ok(WtEvent::Pong { .. })));
    }

    /// A close during the handshake ends the session at once, though the server never answers.
    #[test]
    fn a_close_during_the_handshake_ends_it_at_once() {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap();
        // A UDP socket that never answers: the QUIC handshake waits for its full deadline.
        let silent = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        let port = silent.local_addr().unwrap().port();
        let target = WtTarget {
            url: format!("https://127.0.0.1:{port}/wt"),
            token: "t".into(),
            session_id: "s".into(),
            cert_hashes: vec![[1; 32]],
            trust: TrustPolicy::default(),
        };
        for drop_sender in [false, true] {
            let mut h = spawn(rt.handle(), target.clone(), WtOptions::default());
            std::thread::sleep(Duration::from_millis(200));
            let started = Instant::now();
            if drop_sender {
                let (dead, _) = mpsc::unbounded_channel();
                drop(std::mem::replace(&mut h.commands, dead));
            } else {
                h.commands.send(WtCommand::Close).unwrap();
            }
            let ev = rt.block_on(async {
                tokio::time::timeout(Duration::from_secs(2), h.events.recv()).await
            });
            assert_eq!(
                ev.ok().flatten(),
                Some(WtEvent::Closed(WtClose::ClientClosed)),
                "drop_sender {drop_sender}"
            );
            assert!(started.elapsed() < Duration::from_secs(1));
        }
        drop(silent);
    }
}
