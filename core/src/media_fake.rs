//! The fake media engine (feature `fake-engine`): a [`MediaCandidate`] that opens no socket and
//! decodes nothing, and reports what a real engine reports on an attach.
//!
//! One fake for the whole repository. The harness drives it with its fixture-pack SDP signatures,
//! no delays and one burst of baseline metrics (`harness/src/fake.rs`); a player shell built with
//! its own `fake-engine` feature (`shells/photon`) drives it with the loader steps spread over
//! time and a steady stream of frame metrics, so the shell's loader, stream health and the
//! automation driver's `frames_at_least` see a session that plays.
//!
//! On [`CandidateCommand::Attach`] it schedules the loader sequence, each step
//! [`FakeEngineConfig::step_delay`] after the one before: `SignalingOpened`, the SDP it was given
//! ([`FakeEngineConfig::sdp`]), `TrickleIce` and `PeerConnected` for both peers, `TrackReady` and
//! `DecoderObserved`, `FirstFrame`, and last `InputChannelReady` (the loader's four signals in
//! its order). An event is handed out by the first
//! [`MediaCandidate::drain`] after it is due, so with a zero delay the whole sequence comes out of
//! the next drain, as it always has for the harness.
//!
//! What it does not do: it never connects to the signaling URL it is given (any URL will do), and
//! it draws nothing into the surface it is handed. A shell that shows the video layer shows it
//! empty.
//!
//! What it reads from the signaling URL: a URL containing [`STALL_MARKER`] gets only
//! `SignalingOpened`, as if the host never sent an offer; [`STALL_AFTER_PC_MARKER`] stops once
//! both peers are connected; [`STEP_MS_MARKER`] sets this attach's step delay; [`SIGNALS_MS_MARKER`]
//! places each of the loader's four signals at its own time after the attach; [`CLOSE_MARKER`]
//! closes the signaling socket with a given code a while after the first frame (a takeover, a
//! dropped socket). A fake control plane
//! uses them to script a
//! launch that never comes up (`fake-quasar`'s `stall_in_starting` and `start_failed`) without the
//! engine opening any socket.

use crate::bench::marker::{synthetic_frame, MarkerFields, FLAG_INPUT_ECHO};
use crate::bench::BenchTap;
use crate::media_candidate::{
    CandidateCommand, CandidateEvent, CandidateFailure, CandidateIdentity, CandidateKind,
    CandidateOutput, CandidateRuntime, MeasurementSource, MediaCandidate, MetricName, MetricSample,
    PeerConnection, SdpRole, TrackKind,
};
use crate::timing::Duration;
use crate::wire::SdpSignature;
use std::collections::VecDeque;

/// Bench mode's synthetic frames: this size, the marker at the top-left, 4 px a cell.
const BENCH_FRAME: (usize, usize) = (256, 144);
const BENCH_CELL: usize = 4;
/// The fake's glass-to-glass: the marker's host time is this long before the frame's present
/// (plus up to [`BENCH_G2G_SWING_MS`] on the varying wave).
pub const BENCH_G2G_MS: f64 = 38.0;
const BENCH_G2G_SWING_MS: f64 = 6.0;
/// The fake's input-to-photon: a key press lights the marker's echo this long after it arrives,
/// for [`BENCH_ECHO_HOLD_MS`].
pub const BENCH_ECHO_MS: u64 = 45;
const BENCH_ECHO_HOLD_MS: u64 = 100;

/// In a signaling URL: the attach stops after `SignalingOpened` (the host never offers).
pub const STALL_MARKER: &str = "fake_engine=stall";

/// In a signaling URL: the attach stops once both peers are connected (no first frame, no input
/// channel). Checked before [`STALL_MARKER`], which it contains.
pub const STALL_AFTER_PC_MARKER: &str = "fake_engine=stall_after_pc";

/// In a signaling URL, followed by a whole number: this attach's loader steps are that many
/// milliseconds apart instead of [`FakeEngineConfig::step_delay`] (a slow launch).
pub const STEP_MS_MARKER: &str = "fake_step_ms=";

/// In a signaling URL, followed by `<code>@<ms>`: the signaling socket closes with that WebSocket
/// close code that many milliseconds after the attach's first frame (`CloseObserved`). `4410` is
/// another device taking the session over; `1006` a dropped socket with the media path intact,
/// which policy re-attaches in place by minting a fresh token. One close per attach: the
/// coordinates a re-attach is given are the control plane's, and carry no marker.
pub const CLOSE_MARKER: &str = "fake_close=";

/// The close a signaling URL asks for ([`CLOSE_MARKER`]): its code and its delay after the first
/// frame.
fn close_override(url: &str) -> Option<(u16, Duration)> {
    let (_, rest) = url.split_once(CLOSE_MARKER)?;
    let spec: String = rest
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == '@')
        .collect();
    let (code, ms) = spec.split_once('@')?;
    Some((code.parse().ok()?, Duration::from_millis(ms.parse().ok()?)))
}

/// Where an attach stops, read from its signaling URL.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stall {
    None,
    AfterSignaling,
    AfterPeers,
}

impl Stall {
    fn from_url(url: &str) -> Stall {
        if url.contains(STALL_AFTER_PC_MARKER) {
            Stall::AfterPeers
        } else if url.contains(STALL_MARKER) {
            Stall::AfterSignaling
        } else {
            Stall::None
        }
    }
}

/// In a signaling URL, followed by four whole numbers separated by commas: this attach's loader
/// signals (`SignalingOpened`, `PeerConnected`, `FirstFrame`, `InputChannelReady`) fall due that
/// many milliseconds after the attach, each event between two signals with the signal after it.
/// Wins over [`STEP_MS_MARKER`]. A launch whose four steps each light at their own time, so a
/// shell's signal-to-paint latency can be measured step by step.
pub const SIGNALS_MS_MARKER: &str = "fake_signals_ms=";

/// The signal times a signaling URL asks for ([`SIGNALS_MS_MARKER`]), if it names all four.
fn signals_override(url: &str) -> Option<[Duration; 4]> {
    let (_, rest) = url.split_once(SIGNALS_MS_MARKER)?;
    let list: String = rest
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == ',')
        .collect();
    let times: Vec<Duration> = list
        .split(',')
        .map(|ms| ms.parse().ok().map(Duration::from_millis))
        .collect::<Option<_>>()?;
    times.try_into().ok()
}

/// The step delay a signaling URL asks for ([`STEP_MS_MARKER`]), if any.
fn step_override(url: &str) -> Option<Duration> {
    let (_, rest) = url.split_once(STEP_MS_MARKER)?;
    let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
    digits.parse().ok().map(Duration::from_millis)
}

/// One SDP the fake reports as observed on an attach.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FakeSdp {
    pub peer: PeerConnection,
    pub role: SdpRole,
    pub signature: SdpSignature,
}

/// The SDP to report for an attach: given whether the session negotiated a microphone, the list,
/// or a contract failure the attach returns.
pub type SdpSource = Box<dyn Fn(bool) -> Result<Vec<FakeSdp>, String> + Send>;

/// Asked on every drain; the first time it answers `true` the fake reports a `4410` close (a
/// takeover). The harness wires its fake control plane's takeover flag here.
pub type CloseWhen = Box<dyn Fn() -> bool + Send>;

/// How the fake reports frames once the first one is out.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum FakeFrames {
    /// One batch of baseline metrics at the attach (20 decode, age, queue and present-interval
    /// samples, CPU and GPU, and the zero counters), then nothing. The harness's evidence.
    Burst,
    /// From the first frame on, every drain reports the frames presented since the last one at
    /// `fps` (present interval, decode time, frame age), plus one input round trip, so stream
    /// health always holds a fresh window.
    Steady { fps: u32 },
    /// As `Steady`, but decode time, frame age and the input round trip drift on a slow,
    /// deterministic wave (a 12 s period), so a shell's live readouts have something to follow.
    Varying { fps: u32 },
}

/// How the fake link behaves under [`FakeFrames::Varying`]: what a shell's connection glyph
/// reads (the web client's `signalQuality`, from loss per second). Process-wide, so a shell's
/// automation can change it while the engine runs ([`set_fake_link`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FakeLink {
    /// No loss.
    Excellent,
    /// One packet lost a second: not clean, not yet fair.
    Good,
    /// Five a second (`SIGNAL_PACKETS_LOST_FAIR` is 3).
    Fair,
    /// Twenty a second (`SIGNAL_PACKETS_LOST_POOR` is 15).
    Poor,
}

impl FakeLink {
    pub const ALL: [FakeLink; 4] = [
        FakeLink::Excellent,
        FakeLink::Good,
        FakeLink::Fair,
        FakeLink::Poor,
    ];

    pub fn name(self) -> &'static str {
        match self {
            FakeLink::Excellent => "excellent",
            FakeLink::Good => "good",
            FakeLink::Fair => "fair",
            FakeLink::Poor => "poor",
        }
    }

    pub fn parse(name: &str) -> Option<FakeLink> {
        FakeLink::ALL.into_iter().find(|link| link.name() == name)
    }

    /// Packets lost per second.
    fn loss_per_second(self) -> u64 {
        match self {
            FakeLink::Excellent => 0,
            FakeLink::Good => 1,
            FakeLink::Fair => 5,
            FakeLink::Poor => 20,
        }
    }
}

static FAKE_LINK: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);
static FAKE_AUDIO_HELD: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Set the fake link every [`FakeFrames::Varying`] engine in this process reports from now on.
pub fn set_fake_link(link: FakeLink) {
    let index = FakeLink::ALL.iter().position(|l| *l == link).unwrap_or(0);
    FAKE_LINK.store(index as u8, std::sync::atomic::Ordering::Relaxed);
}

/// The fake link in effect.
pub fn fake_link() -> FakeLink {
    FakeLink::ALL[usize::from(FAKE_LINK.load(std::sync::atomic::Ordering::Relaxed)).min(3)]
}

/// Whether the newest fake engine holds the host's sound silent
/// ([`CandidateCommand::HoldStreamAudio`]): what it would play is not heard. A shell's automation
/// reads it as the engine's own word, beside what policy published.
pub fn fake_audio_held() -> bool {
    FAKE_AUDIO_HELD.load(std::sync::atomic::Ordering::Relaxed)
}

/// What a [`FakeEngine`] is built from.
pub struct FakeEngineConfig {
    pub identity: CandidateIdentity,
    pub sdp: SdpSource,
    /// The time between two loader steps. Zero: the whole sequence is due at the attach.
    pub step_delay: Duration,
    pub frames: FakeFrames,
    pub close_when: Option<CloseWhen>,
}

impl FakeEngineConfig {
    /// The shell's fake: loader steps `step_delay` apart, steady frames at 60 fps, and a minimal
    /// offer/answer pair per peer.
    pub fn shell(step_delay: Duration) -> Self {
        FakeEngineConfig {
            identity: CandidateIdentity::Synthetic {
                simulated_kind: CandidateKind::Gstreamer,
                dependency_revision: "fake-engine".into(),
                presentation_path: "none (the fake engine draws nothing)".into(),
            },
            sdp: Box::new(|_microphone| Ok(minimal_sdp())),
            step_delay,
            frames: FakeFrames::Steady { fps: 60 },
            close_when: None,
        }
    }
}

/// An offer and an answer for each peer, with empty signatures: no media sections, so no codec
/// for policy to check against the capability report.
pub fn minimal_sdp() -> Vec<FakeSdp> {
    let mut out = Vec::new();
    for peer in [PeerConnection::Video, PeerConnection::Audio] {
        for role in [SdpRole::HostOffer, SdpRole::ClientAnswer] {
            out.push(FakeSdp {
                peer,
                role,
                signature: SdpSignature {
                    bundle: Vec::new(),
                    media: Vec::new(),
                },
            });
        }
    }
    out
}

/// The fake engine. See the module docs.
pub struct FakeEngine {
    config: FakeEngineConfig,
    runtime: Option<CandidateRuntime>,
    /// Events not yet due, with the clock time (ns) each becomes due.
    scheduled: VecDeque<(u64, CandidateEvent)>,
    events: VecDeque<CandidateEvent>,
    metrics: VecDeque<MetricSample>,
    close_observed: bool,
    /// Steady frames: the clock time of the last frame reported, once the first frame is out.
    last_frame_ns: Option<u64>,
    /// When the first frame of the current attach is due; steady frames start there.
    first_frame_due_ns: Option<u64>,
    /// Bench mode: each steady frame is painted with the bench app's marker and fed here.
    bench: Option<BenchTap>,
    bench_frame_index: u32,
    /// The engine clock (ns) and the wall clock (unix ms) at the first bench frame: present
    /// times are the engine clock from there, so they never step back between drains.
    bench_epoch: Option<(u64, f64)>,
    /// When the marker's input echo lights (engine clock, ns), after a key press.
    echo_from_ns: Option<u64>,
    /// Varying frames: packets lost so far on the fake link (its cumulative gauge), and the
    /// clock time it was last advanced to.
    lost: (u64, Option<u64>),
    /// The host's sound is held silent ([`CandidateCommand::HoldStreamAudio`]).
    audio_held: bool,
}

impl FakeEngine {
    pub fn with_config(config: FakeEngineConfig) -> Self {
        FakeEngine {
            config,
            runtime: None,
            scheduled: VecDeque::new(),
            events: VecDeque::new(),
            metrics: VecDeque::new(),
            close_observed: false,
            last_frame_ns: None,
            first_frame_due_ns: None,
            bench: None,
            bench_frame_index: 0,
            bench_epoch: None,
            echo_from_ns: None,
            lost: (0, None),
            audio_held: false,
        }
    }

    /// Whether this engine holds the host's sound silent.
    pub fn audio_held(&self) -> bool {
        self.audio_held
    }

    fn timestamp(&self) -> Result<u64, CandidateFailure> {
        self.runtime
            .as_ref()
            .map(|runtime| runtime.clock.now_ns())
            .ok_or_else(|| CandidateFailure::Contract("candidate was not configured".into()))
    }

    fn emit_metric(
        &mut self,
        name: MetricName,
        source: MeasurementSource,
        value: f64,
    ) -> Result<(), CandidateFailure> {
        let observed_at_ns = self.timestamp()?;
        self.metrics.push_back(MetricSample {
            name,
            source,
            observed_at_ns,
            value,
        });
        Ok(())
    }

    fn emit_baseline_metrics(&mut self) -> Result<(), CandidateFailure> {
        self.emit_metric(
            MetricName::FirstFrameMs,
            MeasurementSource::CandidateInternal,
            32.0,
        )?;
        for index in 0..20 {
            let delta = f64::from(index) / 100.0;
            for (name, source, value) in [
                (
                    MetricName::DecodeMs,
                    MeasurementSource::CandidateInternal,
                    2.0 + delta,
                ),
                (
                    MetricName::FrameAgeMs,
                    MeasurementSource::CandidateInternal,
                    9.0 + delta,
                ),
                (
                    MetricName::QueueToPresentMs,
                    MeasurementSource::PresentationAdapter,
                    1.0 + delta,
                ),
                (
                    MetricName::PresentIntervalMs,
                    MeasurementSource::PresentationAdapter,
                    8.33 + delta,
                ),
                (
                    MetricName::AudioQueueDepthMs,
                    MeasurementSource::AudioAdapter,
                    10.0 + delta,
                ),
            ] {
                self.emit_metric(name, source, value)?;
            }
        }
        for index in 0..5 {
            self.emit_metric(
                MetricName::CpuPercent,
                MeasurementSource::HostTelemetry,
                4.0 + f64::from(index) / 10.0,
            )?;
            self.emit_metric(
                MetricName::GpuPercent,
                MeasurementSource::HostTelemetry,
                8.0 + f64::from(index) / 10.0,
            )?;
        }
        for (name, source) in [
            (
                MetricName::StaleFrameDrops,
                MeasurementSource::PresentationAdapter,
            ),
            (MetricName::AudioUnderruns, MeasurementSource::AudioAdapter),
            (
                MetricName::AudioQueueUnderruns,
                MeasurementSource::AudioAdapter,
            ),
            (MetricName::AudioStalledMs, MeasurementSource::AudioAdapter),
            (
                MetricName::FullFrameCpuCopies,
                MeasurementSource::PresentationAdapter,
            ),
        ] {
            self.emit_metric(name, source, 0.0)?;
        }
        Ok(())
    }

    /// Schedule the attach sequence from `now`.
    fn schedule_attach(
        &mut self,
        now: u64,
        microphone: bool,
        stall: Stall,
        step_delay: Duration,
        signals: Option<[Duration; 4]>,
    ) -> Result<(), CandidateFailure> {
        if stall == Stall::AfterSignaling {
            self.scheduled
                .push_back((now, CandidateEvent::SignalingOpened));
            self.first_frame_due_ns = None;
            self.last_frame_ns = None;
            return Ok(());
        }
        let sdp = (self.config.sdp)(microphone).map_err(CandidateFailure::Contract)?;
        let step = u64::try_from(step_delay.as_nanos()).unwrap_or(u64::MAX);
        let mut steps: Vec<Vec<CandidateEvent>> = vec![vec![CandidateEvent::SignalingOpened]];
        steps.push(
            sdp.into_iter()
                .map(|sdp| CandidateEvent::SdpObserved {
                    peer: sdp.peer,
                    role: sdp.role,
                    signature: sdp.signature,
                })
                .collect(),
        );
        steps.push(vec![
            CandidateEvent::TrickleIce {
                peer: PeerConnection::Video,
            },
            CandidateEvent::TrickleIce {
                peer: PeerConnection::Audio,
            },
            CandidateEvent::PeerConnected {
                peer: PeerConnection::Video,
            },
            CandidateEvent::PeerConnected {
                peer: PeerConnection::Audio,
            },
        ]);
        // The loader's four signals arrive in its order: the socket, the video peer, the first
        // frame, then the input channel.
        let frame_step;
        if stall == Stall::AfterPeers {
            frame_step = None;
        } else {
            steps.push(vec![
                CandidateEvent::TrackReady {
                    track: TrackKind::Video,
                },
                CandidateEvent::TrackReady {
                    track: TrackKind::Audio,
                },
                CandidateEvent::DecoderObserved {
                    factory: "fake-videotoolbox".into(),
                    hardware: true,
                },
            ]);
            let mut frame = vec![CandidateEvent::FirstFrame];
            if microphone {
                frame.push(CandidateEvent::TrackReady {
                    track: TrackKind::Microphone,
                });
            }
            frame_step = Some(steps.len());
            steps.push(frame);
            steps.push(vec![CandidateEvent::InputChannelReady {
                ordered: true,
                reliable: true,
            }]);
        }
        // With signal times, each step falls due with the loader signal it leads to: the SDP with
        // the peers, the tracks and the decoder with the first frame.
        const SIGNAL_OF_STEP: [usize; 6] = [0, 1, 1, 2, 2, 3];
        let mut due = now;
        let mut first_frame_due = None;
        for (index, events) in steps.into_iter().enumerate() {
            if let Some(signals) = signals {
                let after =
                    u64::try_from(signals[SIGNAL_OF_STEP[index]].as_nanos()).unwrap_or(u64::MAX);
                due = now.saturating_add(after);
            } else if index > 0 {
                due = due.saturating_add(step);
            }
            if Some(index) == frame_step {
                first_frame_due = Some(due);
            }
            self.scheduled
                .extend(events.into_iter().map(|event| (due, event)));
        }
        self.first_frame_due_ns = first_frame_due;
        self.last_frame_ns = None;
        Ok(())
    }

    /// Move every scheduled event that is due into the outgoing queue.
    fn release_due(&mut self, now: u64) {
        while self.scheduled.front().is_some_and(|(due, _)| *due <= now) {
            if let Some((_, event)) = self.scheduled.pop_front() {
                self.events.push_back(event);
            }
        }
    }

    /// Steady frames: one present-interval sample per frame since the last report (at most two
    /// seconds' worth), timed on the frame grid, plus decode time, frame age and an input round
    /// trip.
    fn emit_steady_frames(&mut self, now: u64, fps: u32, varying: bool) {
        // A triangle wave from 0 to 1 and back over 12 s, on the engine's own clock.
        let wave = |at: u64| -> f64 {
            if !varying {
                return 0.0;
            }
            let phase = (at / 1_000_000) % 12_000;
            let up = if phase < 6_000 { phase } else { 12_000 - phase };
            up as f64 / 6_000.0
        };
        let Some(first) = self.first_frame_due_ns.filter(|first| *first <= now) else {
            return;
        };
        let interval = 1_000_000_000 / u64::from(fps.max(1));
        let start = self.last_frame_ns.unwrap_or(first);
        let frames = (now.saturating_sub(start) / interval).min(u64::from(fps) * 2);
        if frames == 0 {
            return;
        }
        // The newest frames, ending at the last grid point before `now`.
        let end = start + (now.saturating_sub(start) / interval) * interval;
        let interval_ms = 1000.0 / f64::from(fps.max(1));
        if self.bench.is_some() && self.bench_epoch.is_none() {
            let unix_ms = crate::timing::SystemTime::now()
                .duration_since(crate::timing::UNIX_EPOCH)
                .map(|elapsed| elapsed.as_secs_f64() * 1000.0)
                .unwrap_or(0.0);
            self.bench_epoch = Some((now, unix_ms));
        }
        for index in (0..frames).rev() {
            let at = end - index * interval;
            if let Some((epoch_ns, epoch_ms)) = self.bench_epoch {
                let present_ms = epoch_ms + (at as f64 - epoch_ns as f64) / 1e6;
                let g2g = BENCH_G2G_MS + BENCH_G2G_SWING_MS * wave(at);
                self.bench_frame(at, present_ms, g2g);
            }
            for (name, source, value) in [
                (
                    MetricName::PresentIntervalMs,
                    MeasurementSource::PresentationAdapter,
                    interval_ms,
                ),
                (
                    MetricName::DecodeMs,
                    MeasurementSource::CandidateInternal,
                    2.0 + 2.0 * wave(at),
                ),
                (
                    MetricName::FramesDecoded,
                    MeasurementSource::CandidateInternal,
                    1.0,
                ),
                (
                    MetricName::FrameAgeMs,
                    MeasurementSource::CandidateInternal,
                    9.0 + 6.0 * wave(at),
                ),
            ] {
                self.metrics.push_back(MetricSample {
                    name,
                    source,
                    observed_at_ns: at,
                    value,
                });
            }
        }
        self.metrics.push_back(MetricSample {
            name: MetricName::InputRttMs,
            source: MeasurementSource::CandidateInternal,
            observed_at_ns: now,
            value: 4.0 + 8.0 * wave(now),
        });
        if varying {
            self.emit_link(now, wave(now));
        }
        self.last_frame_ns = Some(end);
    }

    /// Varying frames: the link's figures a real engine reads from `get-stats` once a drain: the
    /// receive bitrate and the jitter buffer drifting on the wave, and the loss the fake link is
    /// set to ([`set_fake_link`]) as the cumulative gauge.
    fn emit_link(&mut self, now: u64, wave: f64) {
        let (lost, since) = self.lost;
        let since = since.unwrap_or(now);
        let per_second = fake_link().loss_per_second();
        // Whole packets only, carried on the clock so a fast drain rate loses nothing.
        let elapsed = now.saturating_sub(since);
        let added = elapsed.saturating_mul(per_second) / 1_000_000_000;
        let consumed = (added * 1_000_000_000)
            .checked_div(per_second)
            .unwrap_or(elapsed);
        self.lost = (lost + added, Some(since + consumed));
        for (name, value) in [
            (MetricName::ReceivedBitrateKbps, 18_000.0 + 6_000.0 * wave),
            (MetricName::JitterHeldMs, 6.0 + 4.0 * wave),
            (MetricName::PacketsLost, self.lost.0 as f64),
        ] {
            self.metrics.push_back(MetricSample {
                name,
                source: MeasurementSource::CandidateInternal,
                observed_at_ns: now,
                value,
            });
        }
    }

    /// Bench mode: paint frame `at` (engine clock) with the bench app's marker, as if the app
    /// rendered it `g2g_ms` before its present at `present_ms` (unix), and feed it to the tap the
    /// way an engine feeds a decoded frame: the meter says which crop it wants, or none.
    fn bench_frame(&mut self, at: u64, present_ms: f64, g2g_ms: f64) {
        let Some(tap) = self.bench.clone() else {
            return;
        };
        let echo = self
            .echo_from_ns
            .is_some_and(|from| at >= from && at < from + BENCH_ECHO_HOLD_MS * 1_000_000);
        if self
            .echo_from_ns
            .is_some_and(|from| at >= from + BENCH_ECHO_HOLD_MS * 1_000_000)
        {
            self.echo_from_ns = None;
        }
        let fields = MarkerFields {
            frame_index: self.bench_frame_index,
            host_time_ms: (present_ms - g2g_ms).max(0.0) as u64,
            scene_id: 1,
            load_level: 0,
            event_flags: if echo { FLAG_INPUT_ECHO } else { 0 },
            render_w: 1920,
            render_h: 1080,
        };
        self.bench_frame_index = self.bench_frame_index.wrapping_add(1);
        let (width, height) = BENCH_FRAME;
        // The frame's present is its place on the engine clock, not when this drain paints it.
        tap.offer(
            width,
            height,
            || present_ms,
            |crop| {
                // Painted at the crop's own size: the marker sits top-left, inside it.
                Some(synthetic_frame(
                    &fields,
                    crop.width,
                    crop.height,
                    0,
                    0,
                    BENCH_CELL,
                ))
            },
        );
    }
}

impl MediaCandidate for FakeEngine {
    fn identity(&self) -> CandidateIdentity {
        self.config.identity.clone()
    }

    fn configure(&mut self, runtime: CandidateRuntime) -> Result<(), CandidateFailure> {
        runtime.surface.validate()?;
        self.runtime = Some(runtime);
        Ok(())
    }

    fn execute(&mut self, command: CandidateCommand) -> Result<(), CandidateFailure> {
        if self.runtime.is_none() {
            return Err(CandidateFailure::Contract(
                "configure must precede candidate commands".into(),
            ));
        }
        match command {
            CandidateCommand::Attach(session) => {
                let now = self.timestamp()?;
                self.scheduled.clear();
                let url = &session.signaling.url;
                let stall = Stall::from_url(url);
                let step_delay = step_override(url).unwrap_or(self.config.step_delay);
                self.schedule_attach(
                    now,
                    session.stream.microphone_granted,
                    stall,
                    step_delay,
                    signals_override(url),
                )?;
                if let (Some((code, after)), Some(first)) =
                    (close_override(url), self.first_frame_due_ns)
                {
                    let after = u64::try_from(after.as_nanos()).unwrap_or(u64::MAX);
                    let due = first.saturating_add(after);
                    let at = self
                        .scheduled
                        .iter()
                        .position(|(when, _)| *when > due)
                        .unwrap_or(self.scheduled.len());
                    self.scheduled
                        .insert(at, (due, CandidateEvent::CloseObserved { code }));
                }
                if self.config.frames == FakeFrames::Burst {
                    self.emit_baseline_metrics()?;
                }
                // With no delay the sequence is due now: hand it out on the next drain, exactly as
                // an attach always has.
                self.release_due(now);
            }
            CandidateCommand::SendInput(payload) => {
                let value: serde_json::Value = serde_json::from_slice(&payload)
                    .map_err(|error| CandidateFailure::Contract(error.to_string()))?;
                // Two shapes are accepted: the canonical `ClockSync::Ping` fixture some harness
                // callers send directly, and an ordinary `input.md` `InputEvent`
                // (`{"t":"mm"|"ma"|"mb"|"ms"|"k"|"gp", ...}`), what `Player::send_input`
                // serializes. Anything else is a contract violation.
                let is_canonical_ping =
                    value["t"] == "ping" && value.get("id").is_some() && value.get("tc").is_some();
                let is_input_event = matches!(
                    value["t"].as_str(),
                    Some("mm" | "ma" | "mb" | "ms" | "k" | "gp")
                );
                if !is_canonical_ping && !is_input_event {
                    return Err(CandidateFailure::Contract(
                        "input is neither the canonical Quasar ping fixture nor a well-formed \
                         input.md message"
                            .into(),
                    ));
                }
                // Bench mode: a key press lights the marker's echo a little later, as the bench
                // app does (one echo at a time; the release that follows is part of it).
                if self.bench.is_some()
                    && value["t"] == "k"
                    && value["pressed"] == true
                    && self.echo_from_ns.is_none()
                {
                    self.echo_from_ns = Some(self.timestamp()? + BENCH_ECHO_MS * 1_000_000);
                }
                // The real engine pings the host on its own once the channel is open; this fake
                // answers any accepted message with an immediate synthetic round trip, reported
                // the way a real one is.
                self.emit_metric(
                    MetricName::InputRttMs,
                    MeasurementSource::CandidateInternal,
                    4.0,
                )?;
            }
            CandidateCommand::SetMicrophone { enabled, .. } => {
                self.events.push_back(CandidateEvent::MicrophoneChanged {
                    enabled,
                    error: None,
                });
            }
            CandidateCommand::SetAudioOutput { device_uid } => {
                self.events.push_back(CandidateEvent::AudioOutputChanged {
                    device: device_uid,
                    error: None,
                });
            }
            CandidateCommand::HoldStreamAudio(held) => {
                self.audio_held = held;
                FAKE_AUDIO_HELD.store(held, std::sync::atomic::Ordering::Relaxed);
            }
            CandidateCommand::RestartIce(peer) => {
                self.events.push_back(CandidateEvent::Recovered { peer });
                self.emit_metric(
                    MetricName::RecoveryMs,
                    MeasurementSource::CandidateInternal,
                    25.0,
                )?;
            }
            // This fake issues no restarts of its own, so there is nothing to hold.
            CandidateCommand::HoldIceRestarts { .. } => {}
            // This fake has no peer connections to replace: every re-attach keeps what it has.
            CandidateCommand::Reattach { .. } => {
                self.events.push_back(CandidateEvent::AttachServed {
                    new_peer_connections: false,
                });
                self.events.push_back(CandidateEvent::Reattached);
            }
            CandidateCommand::SourceSwapped { .. } => {
                self.events.push_back(CandidateEvent::SwapContinuous);
            }
            // Pacing, ticks, resizes and a rebind are surface business; this fake draws nothing,
            // so each is accepted and produces nothing observable.
            CandidateCommand::SetPresentPacing(_)
            | CandidateCommand::PresentTick
            | CandidateCommand::ReconfigureSurface { .. }
            | CandidateCommand::RebindSurface(_) => {}
            CandidateCommand::SetBenchTap(tap) => {
                self.bench = tap;
                self.bench_epoch = None;
                self.echo_from_ns = None;
            }
            CandidateCommand::Stop => {
                self.scheduled.clear();
                self.first_frame_due_ns = None;
                self.last_frame_ns = None;
                self.events.push_back(CandidateEvent::Stopped);
            }
        }
        Ok(())
    }

    fn drain(&mut self) -> CandidateOutput {
        if let Ok(now) = self.timestamp() {
            self.release_due(now);
            if let FakeFrames::Steady { fps } = self.config.frames {
                self.emit_steady_frames(now, fps, false);
            }
            if let FakeFrames::Varying { fps } = self.config.frames {
                self.emit_steady_frames(now, fps, true);
            }
        }
        if !self.close_observed && self.config.close_when.as_ref().is_some_and(|close| close()) {
            self.events
                .push_back(CandidateEvent::CloseObserved { code: 4410 });
            self.close_observed = true;
        }
        CandidateOutput {
            events: self.events.drain(..).collect(),
            metrics: self.metrics.drain(..).collect(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media_candidate::{CandidateConfig, MeasurementClock, NativeSurface};
    use crate::player::{MediaSession, SignalingCoordinates, StreamDescription};
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::Arc;
    use uuid::Uuid;

    #[derive(Default)]
    struct ManualClock(AtomicU64);

    impl MeasurementClock for ManualClock {
        fn now_ns(&self) -> u64 {
            self.0.load(Ordering::SeqCst)
        }
    }

    fn session() -> MediaSession {
        MediaSession {
            session_id: Uuid::from_u128(1),
            signaling: SignalingCoordinates {
                url: "wss://quasar.invalid/signal".into(),
                token: "t".into(),
                ice_servers: Vec::new(),
            },
            stream: StreamDescription {
                width: 1280,
                height: 720,
                fps: 60,
                bitrate_kbps: 10_000,
                codec: None,
                microphone_granted: false,
                rungs: Vec::new(),
                external_resize_supported: None,
                external_width: None,
                external_height: None,
                external_owner: None,
                render_width: None,
                render_height: None,
                ui_scale: None,
                playout0_ms: None,
            },
            reattach: false,
            webtransport: None,
            advertised_codecs: Default::default(),
            udp_relays_only: false,
        }
    }

    fn engine(step_ms: u64) -> (FakeEngine, Arc<ManualClock>) {
        let clock = Arc::new(ManualClock::default());
        let mut engine =
            FakeEngine::with_config(FakeEngineConfig::shell(Duration::from_millis(step_ms)));
        engine
            .configure(CandidateRuntime {
                surface: NativeSurface::headless(1280, 720),
                clock: Arc::clone(&clock) as Arc<dyn MeasurementClock>,
                config: CandidateConfig::default(),
            })
            .unwrap();
        (engine, clock)
    }

    #[test]
    fn bench_mode_paints_marked_frames_the_meter_reads() {
        let (mut engine, clock) = engine(0);
        let tap = BenchTap::new();
        engine
            .execute(CandidateCommand::SetBenchTap(Some(tap.clone())))
            .unwrap();
        engine.execute(CandidateCommand::Attach(session())).unwrap();
        let _ = engine.drain();
        for step in 1..=10u64 {
            clock.0.store(step * 250_000_000, Ordering::SeqCst);
            let _ = engine.drain();
        }
        // A key: the echo lights 45 ms later.
        let key = br#"{"t":"k","code":48,"pressed":true}"#.to_vec();
        let sent_ns = clock.0.load(Ordering::SeqCst);
        engine.execute(CandidateCommand::SendInput(key)).unwrap();
        // The press, on the meter's clock: the frame grid's wall time at `sent_ns`.
        let (epoch_ns, epoch_ms) = engine.bench_epoch.unwrap();
        tap.with(|meter| {
            meter.note_input_sent(epoch_ms + (sent_ns as f64 - epoch_ns as f64) / 1e6)
        });
        for step in 11..=20u64 {
            clock.0.store(step * 250_000_000, Ordering::SeqCst);
            let _ = engine.drain();
        }
        let report = tap.report();
        assert!(report.decoded > 250, "{report:?}");
        let g2g = report.g2g.unwrap();
        assert!((g2g.p50_ms - BENCH_G2G_MS).abs() < 1.0, "{g2g:?}");
        let i2p = report.i2p.expect("the echo answered the key");
        assert_eq!(i2p.n, 1);
        assert!(
            i2p.p50_ms >= BENCH_ECHO_MS as f64 && i2p.p50_ms < BENCH_ECHO_MS as f64 + 17.0,
            "{i2p:?}"
        );
        assert_eq!(report.missing_indices, 0);
        assert!(report.windows >= 4);
        // Off: no more frames reach the tap.
        engine.execute(CandidateCommand::SetBenchTap(None)).unwrap();
        clock.0.store(6_000_000_000, Ordering::SeqCst);
        let _ = engine.drain();
        assert_eq!(tap.report().frames, report.frames);
    }

    #[test]
    fn loader_steps_come_out_as_they_fall_due_then_frames_flow() {
        let (mut engine, clock) = engine(100);
        engine.execute(CandidateCommand::Attach(session())).unwrap();
        let first = engine.drain();
        assert_eq!(first.events, vec![CandidateEvent::SignalingOpened]);
        clock.0.store(250_000_000, Ordering::SeqCst);
        let middle = engine.drain();
        assert!(middle
            .events
            .iter()
            .any(|event| matches!(event, CandidateEvent::PeerConnected { .. })));
        assert!(!middle.events.contains(&CandidateEvent::FirstFrame));
        assert!(middle.metrics.is_empty(), "no frames before the first");
        clock.0.store(1_000_000_000, Ordering::SeqCst);
        let rest = engine.drain();
        assert!(rest.events.contains(&CandidateEvent::FirstFrame));
        let presents = |output: &CandidateOutput| {
            output
                .metrics
                .iter()
                .filter(|sample| sample.name == MetricName::PresentIntervalMs)
                .count()
        };
        // First frame due at 400 ms (the fifth step); 600 ms at 60 fps is 36 frames.
        assert_eq!(presents(&rest), 36);
        clock.0.store(1_500_000_000, Ordering::SeqCst);
        assert_eq!(presents(&engine.drain()), 30);
        engine.execute(CandidateCommand::Stop).unwrap();
        clock.0.store(2_000_000_000, Ordering::SeqCst);
        let stopped = engine.drain();
        assert_eq!(stopped.events, vec![CandidateEvent::Stopped]);
        assert_eq!(presents(&stopped), 0);
    }

    #[test]
    fn a_held_stream_audio_is_held_until_released() {
        let (mut engine, _clock) = engine(100);
        engine.execute(CandidateCommand::Attach(session())).unwrap();
        assert!(!engine.audio_held());
        engine
            .execute(CandidateCommand::HoldStreamAudio(true))
            .unwrap();
        assert!(engine.audio_held());
        engine
            .execute(CandidateCommand::HoldStreamAudio(false))
            .unwrap();
        assert!(!engine.audio_held());
    }

    #[test]
    fn the_fake_link_names_round_trip() {
        for link in FakeLink::ALL {
            assert_eq!(FakeLink::parse(link.name()), Some(link));
        }
        assert_eq!(FakeLink::parse("great"), None);
    }

    #[test]
    fn varying_frames_drift_and_steady_ones_do_not() {
        let rtts = |frames: FakeFrames| {
            let clock = Arc::new(ManualClock::default());
            let mut config = FakeEngineConfig::shell(Duration::ZERO);
            config.frames = frames;
            let mut engine = FakeEngine::with_config(config);
            engine
                .configure(CandidateRuntime {
                    surface: NativeSurface::headless(1280, 720),
                    clock: Arc::clone(&clock) as Arc<dyn MeasurementClock>,
                    config: CandidateConfig::default(),
                })
                .unwrap();
            engine.execute(CandidateCommand::Attach(session())).unwrap();
            let mut seen = Vec::new();
            for second in 1..=4u64 {
                clock.0.store(second * 1_500_000_000, Ordering::SeqCst);
                for sample in engine.drain().metrics {
                    if sample.name == MetricName::InputRttMs {
                        seen.push(sample.value);
                    }
                }
            }
            seen
        };
        let steady = rtts(FakeFrames::Steady { fps: 60 });
        assert!(steady.iter().all(|value| *value == 4.0), "{steady:?}");
        let varying = rtts(FakeFrames::Varying { fps: 60 });
        assert!(
            varying.windows(2).any(|pair| pair[0] != pair[1]),
            "{varying:?}"
        );
        assert!(
            varying.iter().all(|value| (4.0..=12.0).contains(value)),
            "{varying:?}"
        );
    }

    #[test]
    fn with_no_delay_the_whole_sequence_is_in_the_next_drain() {
        let (mut engine, _clock) = engine(0);
        engine.execute(CandidateCommand::Attach(session())).unwrap();
        let output = engine.drain();
        assert_eq!(
            output.events.first(),
            Some(&CandidateEvent::SignalingOpened)
        );
        let at = |wanted: &CandidateEvent| output.events.iter().position(|e| e == wanted);
        let frame = at(&CandidateEvent::FirstFrame).expect("a first frame");
        assert_eq!(
            output.events.last(),
            Some(&CandidateEvent::InputChannelReady {
                ordered: true,
                reliable: true,
            }),
            "the input channel is the loader's last signal"
        );
        assert!(frame < output.events.len() - 1);
    }

    #[test]
    fn a_stall_after_the_peers_never_presents_and_a_step_override_slows_the_attach() {
        let (mut engine, clock) = engine(10);
        let mut stalled = session();
        stalled.signaling.url =
            format!("wss://127.0.0.1:1/v1/signal?{STALL_AFTER_PC_MARKER}&{STEP_MS_MARKER}1000");
        engine.execute(CandidateCommand::Attach(stalled)).unwrap();
        clock.0.store(1_500_000_000, Ordering::SeqCst);
        let early = engine.drain();
        assert!(!early
            .events
            .iter()
            .any(|event| matches!(event, CandidateEvent::PeerConnected { .. })));
        clock.0.store(60_000_000_000, Ordering::SeqCst);
        let late = engine.drain();
        assert!(late
            .events
            .iter()
            .any(|event| matches!(event, CandidateEvent::PeerConnected { .. })));
        assert!(!late.events.contains(&CandidateEvent::FirstFrame));
        assert!(!late
            .events
            .iter()
            .any(|event| matches!(event, CandidateEvent::InputChannelReady { .. })));
        assert!(late.metrics.is_empty());
    }

    #[test]
    fn signal_times_in_the_url_place_each_loader_signal_on_its_own() {
        let (mut engine, clock) = engine(10);
        let mut paced = session();
        paced.signaling.url =
            format!("wss://127.0.0.1:1/v1/signal?{SIGNALS_MS_MARKER}100,700,1300,1900");
        engine.execute(CandidateCommand::Attach(paced)).unwrap();
        let mut seen = Vec::new();
        for ms in [0u64, 99, 100, 699, 700, 1299, 1300, 1899, 1900] {
            clock.0.store(ms * 1_000_000, Ordering::SeqCst);
            for event in engine.drain().events {
                let signal = match event {
                    CandidateEvent::SignalingOpened => "signaling",
                    CandidateEvent::PeerConnected {
                        peer: PeerConnection::Video,
                    } => "peer",
                    CandidateEvent::FirstFrame => "frame",
                    CandidateEvent::InputChannelReady { .. } => "input",
                    _ => continue,
                };
                seen.push((ms, signal));
            }
        }
        assert_eq!(
            seen,
            vec![
                (100, "signaling"),
                (700, "peer"),
                (1300, "frame"),
                (1900, "input")
            ]
        );
        assert_eq!(signals_override("x?fake_signals_ms=1,2,3"), None);
    }

    #[test]
    fn a_stall_marker_in_the_signaling_url_stops_after_the_socket_opens() {
        let (mut engine, clock) = engine(10);
        let mut stalled = session();
        stalled.signaling.url = format!("wss://127.0.0.1:1/v1/signal?{STALL_MARKER}");
        engine.execute(CandidateCommand::Attach(stalled)).unwrap();
        clock.0.store(5_000_000_000, Ordering::SeqCst);
        let output = engine.drain();
        assert_eq!(output.events, vec![CandidateEvent::SignalingOpened]);
        assert!(output.metrics.is_empty());
    }

    #[test]
    fn a_close_marker_closes_the_socket_after_the_first_frame_once() {
        let (mut engine, clock) = engine(100);
        let mut closing = session();
        closing.signaling.url = format!("wss://127.0.0.1:1/v1/signal?{CLOSE_MARKER}4410@1000");
        engine.execute(CandidateCommand::Attach(closing)).unwrap();
        // The first frame is due at 400 ms (the fifth step), the close a second after it.
        clock.0.store(1_399_000_000, Ordering::SeqCst);
        let before = engine.drain();
        assert!(before.events.contains(&CandidateEvent::FirstFrame));
        assert!(!before
            .events
            .contains(&CandidateEvent::CloseObserved { code: 4410 }));
        clock.0.store(1_400_000_000, Ordering::SeqCst);
        assert_eq!(
            engine.drain().events,
            vec![CandidateEvent::CloseObserved { code: 4410 }]
        );
        clock.0.store(9_000_000_000, Ordering::SeqCst);
        assert!(!engine
            .drain()
            .events
            .contains(&CandidateEvent::CloseObserved { code: 4410 }));
        assert_eq!(
            close_override("x?fake_close=1006@250"),
            Some((1006, Duration::from_millis(250)))
        );
        assert_eq!(close_override("x?fake_close=1006"), None);
    }
}
