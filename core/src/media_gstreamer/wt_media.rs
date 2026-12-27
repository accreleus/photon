//! A session's media over WebTransport on macOS (OF2-P, `docs/spec/photon-pyrowave-webtransport.md`
//! §1, §5–§9): the [`crate::webtransport`] session on its own thread, PyroWave decoded on Metal
//! into an NV12 `CVPixelBuffer`, H.264/HEVC access units through `appsrc ! parse ! vtdec`, Opus
//! through `appsrc ! opusdec`, every picture into the same present path WebRTC uses.
//!
//! The candidate owns this instead of an `InteractiveSession` while the WebTransport connection
//! lives. When it ends with a fallback reason, [`WtMedia::outcome`] says so and the candidate
//! attaches the session's WebRTC signaling instead (`control-api.md` §Transport fallback).

use crate::timing::{Duration, Instant};
use std::ptr::NonNull;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

use block2::RcBlock;

use gst::prelude::*;
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2_core_foundation::{CFBoolean, CFDictionary, CFNumber, CFRetained, CFString, CFType};
use objc2_core_video::{
    kCVPixelBufferHeightKey, kCVPixelBufferIOSurfacePropertiesKey,
    kCVPixelBufferMetalCompatibilityKey, kCVPixelBufferPixelFormatTypeKey, kCVPixelBufferWidthKey,
    kCVPixelFormatType_420YpCbCr8BiPlanarFullRange,
    kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange, CVPixelBuffer, CVPixelBufferGetIOSurface,
    CVPixelBufferPool,
};
use objc2_metal::{
    MTLCommandBuffer, MTLDevice, MTLPixelFormat, MTLStorageMode, MTLTexture, MTLTextureDescriptor,
    MTLTextureUsage,
};
use serde_json::Value;
use tokio::sync::mpsc;

use super::apple::{self, PresentPacer, PresentPathArgs, PresentSink};
use super::telemetry::CandidateTelemetry;
use super::video::{CaptureTimes, DecodeStarts, VideoCodec, VideoTailContext};
use super::FatalReason;
use crate::media_candidate::{
    CandidateEvent, MeasurementSource, MetricName, NativeSurface, NativeSurfaceKind,
    PeerConnection, TrackKind,
};
use crate::media_shared::latency::LatencyInstrument;
use crate::media_shared::present::{
    ColorMatrix, ColorRange, ColorTransfer, CvPixelBufferFrame, FrameColorimetry, FrameSurface,
    FrameTimings, NullMetalSink, PresentFrame,
};
use crate::media_shared::SessionObserver;
use crate::pyrowave::metal::{self as pw_metal, DecodeTarget, MetalDecoder};
use crate::webtransport::session::{
    self, FrameSlot, WtClose, WtCommand, WtEvent, WtOptions, WtTarget,
};
use crate::webtransport::wire::HelloAck;

/// How a WebTransport session ended, for the candidate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum WtOutcome {
    /// Fall back to WebRTC, reporting `reason` (`transport.fallback`); `cause` is for a person.
    Fallback { reason: &'static str, cause: String },
    /// The session is over for this client (taken over, ended, or closed by us).
    Ended(WtClose),
}

/// The running WebTransport media of one session.
pub(crate) struct WtMedia {
    commands: mpsc::UnboundedSender<WtCommand>,
    pacer: PresentPacer,
    present_worker: Option<JoinHandle<()>>,
    pump: Option<JoinHandle<()>>,
    outcome: Arc<Mutex<Option<WtOutcome>>>,
    stop: Arc<AtomicBool>,
    /// The host's sound is held silent (`CandidateCommand::HoldStreamAudio`).
    audio_held: Arc<AtomicBool>,
    /// When the attach started: the launch's signaling token was minted just before.
    started_at: Instant,
}

/// What the pump needs besides the connection.
struct PumpContext {
    telemetry: CandidateTelemetry,
    pacer: PresentPacer,
    latency: Arc<Mutex<LatencyInstrument>>,
    native_surface_supported: bool,
    fatal_tx: mpsc::UnboundedSender<FatalReason>,
    outcome: Arc<Mutex<Option<WtOutcome>>>,
    stop: Arc<AtomicBool>,
    max_pixels: u64,
    /// The standard-codec branch's fatal errors: a decoder that cannot go on falls back.
    fatal_rx: Option<mpsc::UnboundedReceiver<FatalReason>>,
    audio_held: Arc<AtomicBool>,
    /// The standard codecs this client offered to decode over WebTransport for the session.
    advertised: crate::advertised_codecs::AdvertisedCodecs,
}

/// A standard-codec stream that decodes nothing for this long after its first access unit has a
/// decoder that cannot play it: fall back (`decoder_unsupported`) rather than show a stalled
/// loader for 45 s.
const STANDARD_DECODE_DEADLINE: Duration = Duration::from_secs(4);

/// PyroWave decodes in flight at once: the decoder's upload ring keeps one slot free.
const MAX_IN_FLIGHT: usize = pw_metal::RING - 1;

/// A PyroWave configuration this client cannot decode (its decoder failed to build, or a decode
/// failed) and that the agent has not replaced after `codec_fallback` for this long: give up on
/// WebTransport and fall back to WebRTC (`decode_error`).
const PYROWAVE_FALLBACK_DEADLINE: Duration = Duration::from_secs(3);

/// What the pump does about PyroWave decode health.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PyroAction {
    None,
    /// Ask the agent for another codec (`codec_fallback decode_error`).
    CodecFallback,
    /// The agent did not switch in time: fall back to WebRTC.
    Fallback,
}

/// PyroWave decode health: when it broke, and whether the agent was asked to switch.
#[derive(Debug, Default)]
struct PyroHealth {
    broken_since: Option<Instant>,
    asked: bool,
    /// The PyroWave configuration this health is about.
    config_id: Option<u8>,
}

impl PyroHealth {
    /// A PyroWave `hello_ack`: its decoder built, or not. A new `config_id` starts afresh; a
    /// repeated one keeps a failure clock that is already running, so an agent that re-sends
    /// the same broken configuration cannot hold off the fallback.
    fn configured(&mut self, config_id: u8, ok: bool, now: Instant) {
        if self.config_id == Some(config_id) {
            if !ok {
                self.broken_since.get_or_insert(now);
            }
            return;
        }
        self.config_id = Some(config_id);
        self.asked = false;
        self.broken_since = (!ok).then_some(now);
    }

    /// The agent moved to a standard codec: whatever broke is over.
    fn left_pyrowave(&mut self) {
        *self = PyroHealth::default();
    }

    fn decode_failed(&mut self, now: Instant) {
        self.broken_since.get_or_insert(now);
    }

    fn decoded(&mut self) {
        self.broken_since = None;
    }

    fn poll(&mut self, now: Instant) -> PyroAction {
        let Some(since) = self.broken_since else {
            return PyroAction::None;
        };
        if now.duration_since(since) >= PYROWAVE_FALLBACK_DEADLINE {
            self.broken_since = None;
            return PyroAction::Fallback;
        }
        if !self.asked {
            self.asked = true;
            return PyroAction::CodecFallback;
        }
        PyroAction::None
    }
}

/// A finished PyroWave decode, sent from Metal's completion thread to the pump.
struct GpuDone {
    frame: CvPixelBufferFrame,
    /// GPU milliseconds, or why the command buffer failed.
    result: Result<f64, String>,
    full_range: bool,
}

impl WtMedia {
    /// Starts the connection and the present path on `surface`.
    ///
    /// Everything about the session, its codecs included, is read from `session` itself.
    pub(crate) fn start(
        session: &crate::player::MediaSession,
        surface: NativeSurface,
        observer: Arc<dyn SessionObserver>,
        telemetry: CandidateTelemetry,
        config: crate::media_candidate::CandidateConfig,
    ) -> Result<Self, crate::media_candidate::CandidateFailure> {
        let pyrowave = crate::pyrowave::metal::decoder_available();
        Self::start_offering(session, pyrowave, surface, observer, telemetry, config)
    }

    /// [`Self::start`], given whether the `hello` offers PyroWave.
    fn start_offering(
        session: &crate::player::MediaSession,
        pyrowave: bool,
        surface: NativeSurface,
        observer: Arc<dyn SessionObserver>,
        telemetry: CandidateTelemetry,
        config: crate::media_candidate::CandidateConfig,
    ) -> Result<Self, crate::media_candidate::CandidateFailure> {
        use crate::media_candidate::CandidateFailure;
        let coords = session
            .webtransport
            .as_ref()
            .ok_or_else(|| CandidateFailure::Contract("no WebTransport coordinates".into()))?;
        let stream = &session.stream;
        let max_pixels =
            (u64::from(stream.width.max(1)) * u64::from(stream.height.max(1))).max(1920 * 1080);
        let cert_hashes = crate::webtransport::trust::decode_cert_hashes(
            coords
                .cert_hashes
                .iter()
                .map(|(a, v)| (a.as_str(), v.as_str())),
        )
        .map_err(CandidateFailure::Contract)?;
        let target = WtTarget {
            url: coords.url.clone(),
            token: coords.token.clone(),
            session_id: session.session_id.to_string(),
            cert_hashes,
            trust: config.trust.clone(),
        };
        let options = WtOptions {
            pyrowave,
            audio_red: true,
            fec: true,
            max_pixels,
            frame_slot: None,
        };
        let latency = Arc::new(Mutex::new(LatencyInstrument::new()));
        let (fatal_tx, fatal_rx) = mpsc::unbounded_channel();
        let present = match surface.kind {
            NativeSurfaceKind::Headless => Self::present(
                NullMetalSink::default(),
                &latency,
                &observer,
                &telemetry,
                &fatal_tx,
                &config,
            ),
            NativeSurfaceKind::MetalLayer => {
                // SAFETY: as `apple::start_session`: the shell keeps the validated layer alive
                // for the session.
                let sink = unsafe {
                    crate::media_shared::metal_render::CaMetalLayerSink::from_layer_ptr(
                        surface.handle,
                    )
                }
                .map_err(|e| CandidateFailure::Media(e.to_string()))?;
                Self::present(sink, &latency, &observer, &telemetry, &fatal_tx, &config)
            }
            other => {
                return Err(CandidateFailure::Contract(format!(
                    "WebTransport cannot present into a {other:?} surface"
                )))
            }
        }
        .map_err(|e| CandidateFailure::Media(e.to_string()))?;

        let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
        let outcome = Arc::new(Mutex::new(None));
        let stop = Arc::new(AtomicBool::new(false));
        let audio_held = Arc::new(AtomicBool::new(false));
        let ctx = PumpContext {
            telemetry,
            pacer: present.pacer.clone(),
            latency,
            native_surface_supported: present.native_surface_supported,
            fatal_tx,
            outcome: outcome.clone(),
            stop: stop.clone(),
            max_pixels,
            fatal_rx: Some(fatal_rx),
            audio_held: audio_held.clone(),
            advertised: session.advertised_codecs.for_webtransport(),
        };
        let pump = std::thread::Builder::new()
            .name("photon-webtransport".into())
            .spawn(move || pump(target, options, cmd_rx, ctx))
            .map_err(|e| CandidateFailure::Media(e.to_string()))?;
        Ok(WtMedia {
            commands: cmd_tx,
            pacer: present.pacer,
            present_worker: present.worker,
            pump: Some(pump),
            outcome,
            stop,
            audio_held,
            started_at: Instant::now(),
        })
    }

    fn present<S: PresentSink + 'static>(
        sink: S,
        latency: &Arc<Mutex<LatencyInstrument>>,
        observer: &Arc<dyn SessionObserver>,
        telemetry: &CandidateTelemetry,
        fatal_tx: &mpsc::UnboundedSender<FatalReason>,
        config: &crate::media_candidate::CandidateConfig,
    ) -> anyhow::Result<apple::PresentPath> {
        apple::spawn_present_path(PresentPathArgs {
            sink,
            latency: latency.clone(),
            first_frame: Arc::new(AtomicBool::new(false)),
            observer: observer.clone(),
            telemetry: Some(telemetry.clone()),
            fatal_tx: fatal_tx.clone(),
            recovery: super::signaling::RecoveryState::new(config.clone()),
            present_health: super::video::PresentHealth::default(),
        })
    }

    /// One `input.md` event from the shell. Presses, releases and anything that changes held
    /// state go on the control stream; pointer motion and scroll as datagrams (§Input). The
    /// input channel's own ping and pong never travel here: on this transport they are control
    /// messages the session sends itself.
    pub(crate) fn send_input_json(&self, json: &str) -> Result<(), String> {
        let event: Value = serde_json::from_str(json).map_err(|e| e.to_string())?;
        let kind = event.get("t").and_then(Value::as_str).unwrap_or("");
        let command = match kind {
            "ping" | "pong" => return Ok(()),
            "mm" | "ma" | "ms" => WtCommand::InputDatagram(event),
            _ => WtCommand::InputReliable(event),
        };
        self.commands
            .send(command)
            .map_err(|_| "the WebTransport session has ended".into())
    }

    /// Holds the host's sound silent, or lets it play.
    pub(crate) fn hold_stream_audio(&self, held: bool) {
        self.audio_held.store(held, Ordering::Relaxed);
    }

    pub(crate) fn set_present_pacing(&self, enabled: bool) {
        self.pacer.set_paced(enabled);
    }

    pub(crate) fn present_tick(&self) {
        self.pacer.tick();
    }

    pub(crate) fn reconfigure_surface(&self, width_px: u32, height_px: u32, generation: u64) {
        self.pacer
            .reconfigure_surface(width_px, height_px, generation);
    }

    pub(crate) fn rebind_surface(
        &self,
        surface: &NativeSurface,
    ) -> Result<(), crate::media_candidate::CandidateFailure> {
        apple::rebind_presentation_surface(&self.pacer, surface)
    }

    /// How long ago the attach started.
    pub(crate) fn age(&self) -> Duration {
        self.started_at.elapsed()
    }

    /// How the session ended, once it has.
    pub(crate) fn outcome(&self) -> Option<WtOutcome> {
        self.outcome.lock().ok().and_then(|o| o.clone())
    }

    /// Closes the connection (`bye client_closed`) and joins the threads. Bounded: a pump that
    /// has not finished within [`STOP_DEADLINE`] is left to end on its own (the session's own
    /// write deadlines end it), so a stuck connection never holds the caller, which may be the
    /// candidate thread starting a fallback.
    pub(crate) fn stop(mut self) {
        self.stop.store(true, Ordering::SeqCst);
        let _ = self.commands.send(WtCommand::Close);
        if let Some(pump) = self.pump.take() {
            if !join_within(pump, STOP_DEADLINE) {
                crate::log_line!(
                    "photon-webtransport: the session did not stop within {} ms; detached",
                    STOP_DEADLINE.as_millis()
                );
            }
        }
        self.pacer.stop();
        if let Some(worker) = self.present_worker.take() {
            let _ = worker.join();
        }
    }
}

/// How long [`WtMedia::stop`] waits for the pump: the `bye` flush plus one control-write
/// deadline, with room to spare.
const STOP_DEADLINE: Duration = Duration::from_secs(2);

/// Joins `handle` if it finishes within `deadline`; otherwise leaves it detached. `true` when
/// it was joined.
fn join_within(handle: JoinHandle<()>, deadline: Duration) -> bool {
    let until = Instant::now() + deadline;
    while !handle.is_finished() {
        if Instant::now() >= until {
            return false;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    let _ = handle.join();
    true
}

impl Drop for WtMedia {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        let _ = self.commands.send(WtCommand::Close);
        self.pacer.stop();
    }
}

/// The PyroWave decode of one configuration: the Metal decoder and an NV12 buffer pool.
struct PyroOut {
    config_id: u8,
    /// The bounded stream capture, when `PHOTON_VIDEO_DUMP_DIR` asks for one.
    capture: Option<PyroCapture>,
    decoder: MetalDecoder,
    device: Retained<ProtocolObject<dyn MTLDevice>>,
    pool: CFRetained<CVPixelBufferPool>,
    full_range: bool,
    width: usize,
    height: usize,
}

/// The configuration's 24-byte `PWV1Header`.
fn ack_description(ack: &HelloAck) -> Result<Vec<u8>, String> {
    use base64::Engine;
    let b64 = ack
        .video
        .description_b64
        .as_deref()
        .ok_or("no description_b64")?;
    base64::engine::general_purpose::STANDARD
        .decode(b64)
        .map_err(|e| e.to_string())
}

/// A bounded capture of the PyroWave stream as received, for diagnosis and the decoder bench
/// (`docs/spec/photon-pyrowave-webtransport.md` §10, the lab plan): off unless
/// `PHOTON_VIDEO_DUMP_DIR` names a directory, like the H.265 capture (`stream_capture`). Writes
/// `pyrowave-<unix ms>.pwv1` (upstream's raw disk format: the configuration's `PWV1Header`,
/// then each decoded frame's received blocks) until `PHOTON_VIDEO_DUMP_MB` megabytes (default
/// 16). A lost block is absent from the file, so it decodes as zero there.
struct PyroCapture {
    file: std::fs::File,
    header: Vec<u8>,
    written: u64,
    limit: u64,
}

impl PyroCapture {
    fn open(header: &[u8]) -> Option<Self> {
        use std::io::Write;
        let dir = std::env::var_os("PHOTON_VIDEO_DUMP_DIR")?;
        let limit = std::env::var("PHOTON_VIDEO_DUMP_MB")
            .ok()
            .and_then(|v| v.parse::<u64>().ok())
            .unwrap_or(16)
            << 20;
        let ms = crate::timing::SystemTime::now()
            .duration_since(crate::timing::UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        let path = std::path::Path::new(&dir).join(format!("pyrowave-{ms}.pwv1"));
        let mut file = std::fs::File::create(&path)
            .map_err(|e| crate::log_line!("photon-webtransport: capture {}: {e}", path.display()))
            .ok()?;
        file.write_all(header).ok()?;
        crate::log_line!(
            "photon-webtransport: capturing PyroWave to {}",
            path.display()
        );
        Some(PyroCapture {
            file,
            header: header.to_vec(),
            written: header.len() as u64,
            limit,
        })
    }

    fn frame(&mut self, upload: &crate::pyrowave::FrameUpload) {
        use std::io::Write;
        if self.written >= self.limit {
            return;
        }
        let frame = crate::pyrowave::frame_from_upload(&self.header, upload);
        let ok = self
            .file
            .write_all(&(frame.len() as u32).to_le_bytes())
            .is_ok()
            && self.file.write_all(&frame).is_ok();
        self.written = if ok {
            self.written + 4 + frame.len() as u64
        } else {
            self.limit
        };
    }
}

fn cf_number(v: i64) -> CFRetained<CFNumber> {
    CFNumber::new_i64(v)
}

impl PyroOut {
    fn new(ack: &HelloAck, max_pixels: u64) -> Result<Self, String> {
        let header = session::pyrowave_header(ack).map_err(|e| format!("{e:?}"))?;
        let device = objc2_metal::MTLCreateSystemDefaultDevice().ok_or("no Metal device")?;
        let decoder = MetalDecoder::new(&device, header, max_pixels).map_err(|e| e.to_string())?;
        let format = if header.full_range {
            kCVPixelFormatType_420YpCbCr8BiPlanarFullRange
        } else {
            kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange
        };
        let io_props = CFDictionary::<CFString, CFType>::empty();
        let fmt = cf_number(i64::from(format));
        let w = cf_number(i64::from(header.width));
        let h = cf_number(i64::from(header.height));
        let yes = CFBoolean::new(true);
        // SAFETY: the keys are Core Video's own constant strings.
        let keys: [&CFString; 5] = unsafe {
            [
                kCVPixelBufferPixelFormatTypeKey,
                kCVPixelBufferWidthKey,
                kCVPixelBufferHeightKey,
                kCVPixelBufferIOSurfacePropertiesKey,
                kCVPixelBufferMetalCompatibilityKey,
            ]
        };
        let values: [&CFType; 5] = [&fmt, &w, &h, &io_props, yes];
        let attrs = CFDictionary::<CFString, CFType>::from_slices(&keys, &values);
        let mut out: *mut CVPixelBufferPool = std::ptr::null_mut();
        // SAFETY: `out` is a valid slot; the attributes dictionary lives for the call.
        let status = unsafe {
            CVPixelBufferPool::create(
                None,
                None,
                Some(attrs.as_opaque()),
                std::ptr::NonNull::from(&mut out),
            )
        };
        let pool = std::ptr::NonNull::new(out)
            .filter(|_| status == 0)
            .ok_or_else(|| format!("CVPixelBufferPoolCreate failed ({status})"))?;
        // SAFETY: a +1 pool we now own.
        let pool = unsafe { CFRetained::from_raw(pool) };
        Ok(PyroOut {
            config_id: ack.config_id,
            capture: PyroCapture::open(&ack_description(ack)?),
            decoder,
            device,
            pool,
            full_range: header.full_range,
            width: header.width as usize,
            height: header.height as usize,
        })
    }

    fn plane(
        &self,
        surface: &objc2_io_surface::IOSurfaceRef,
        format: MTLPixelFormat,
        w: usize,
        h: usize,
        plane: usize,
    ) -> Result<Retained<ProtocolObject<dyn MTLTexture>>, String> {
        // SAFETY: a plain 2D descriptor with valid dimensions.
        let desc = unsafe {
            MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(
                format, w, h, false,
            )
        };
        desc.setUsage(MTLTextureUsage::ShaderWrite | MTLTextureUsage::ShaderRead);
        desc.setStorageMode(MTLStorageMode::Shared);
        self.device
            .newTextureWithDescriptor_iosurface_plane(&desc, surface, plane)
            .ok_or_else(|| format!("no texture over IOSurface plane {plane}"))
    }

    /// Starts decoding `upload` into a fresh pixel buffer. The pixel buffer and the outcome
    /// arrive on `done` when the GPU finishes; nothing here waits for it.
    fn submit(
        &mut self,
        upload: &crate::pyrowave::FrameUpload,
        done: &mpsc::UnboundedSender<GpuDone>,
    ) -> Result<(), String> {
        let mut out: *mut CVPixelBuffer = std::ptr::null_mut();
        // SAFETY: `out` is a valid slot; the pool is live.
        let status = unsafe {
            CVPixelBufferPool::create_pixel_buffer(
                None,
                &self.pool,
                std::ptr::NonNull::from(&mut out),
            )
        };
        let buffer = std::ptr::NonNull::new(out)
            .filter(|_| status == 0)
            .ok_or_else(|| format!("CVPixelBufferPoolCreatePixelBuffer failed ({status})"))?;
        // SAFETY: a +1 pixel buffer we now own.
        let buffer = unsafe { CFRetained::from_raw(buffer) };
        let surface =
            CVPixelBufferGetIOSurface(Some(&buffer)).ok_or("the pixel buffer has no IOSurface")?;
        let luma = self.plane(
            &surface,
            MTLPixelFormat::R8Unorm,
            self.width,
            self.height,
            0,
        )?;
        let chroma = self.plane(
            &surface,
            MTLPixelFormat::RG8Unorm,
            self.width / 2,
            self.height / 2,
            1,
        )?;
        let cmd = self
            .decoder
            .encode(
                upload,
                &DecodeTarget {
                    luma: &luma,
                    chroma: &chroma,
                },
            )
            .map_err(|e| e.to_string())?;
        // The command buffer retains the plane textures, and through them the IOSurface, until
        // it completes; the pixel buffer goes to the handler, which hands it on. The block must
        // be `Fn`, so its one-shot state sits behind a `Mutex` only Metal's thread touches.
        let pending = Mutex::new(Some((
            CvPixelBufferFrame::from_retained(buffer),
            done.clone(),
            self.full_range,
        )));
        let handler = RcBlock::new(move |cmd: NonNull<ProtocolObject<dyn MTLCommandBuffer>>| {
            let Some((frame, done, full_range)) = pending.lock().ok().and_then(|mut p| p.take())
            else {
                return;
            };
            // SAFETY: Metal passes the live command buffer that completed.
            let cmd = unsafe { cmd.as_ref() };
            let result = pw_metal::finished(cmd)
                .map(|t| t.gpu_ms)
                .map_err(|e| e.to_string());
            let _ = done.send(GpuDone {
                frame,
                result,
                full_range,
            });
        });
        // SAFETY: `handler` is a live block for the duration of this call; Metal copies it.
        unsafe { cmd.addCompletedHandler(RcBlock::as_ptr(&handler)) };
        cmd.commit();
        Ok(())
    }
}

/// Bytes an access-unit appsrc queues before it drops the oldest: about two seconds of a
/// 60 Mb/s stream. Only a decoder that has stopped taking input ever reaches it.
const VIDEO_QUEUE_BYTES: u64 = 16 << 20;
/// Bytes the Opus appsrc queues before it drops the oldest: some seconds of 10 ms packets.
const AUDIO_QUEUE_BYTES: u64 = 256 << 10;

/// A live appsrc that never blocks the pump and never grows without bound: past `max_bytes` it
/// drops its oldest buffers (`leaky-type=downstream`). Below that it behaves exactly as an
/// unbounded one, so a decoder keeping up sees no change in latency.
fn bounded_appsrc(caps: &gst::Caps, max_bytes: u64) -> gst_app::AppSrc {
    gst_app::AppSrc::builder()
        .caps(caps)
        .is_live(true)
        .format(gst::Format::Time)
        .do_timestamp(true)
        .block(false)
        .max_bytes(max_bytes)
        .leaky_type(gst_app::AppLeakyType::Downstream)
        .build()
}

/// The standard-codec and audio GStreamer branches, built on first use.
struct Branches {
    pipeline: gst::Pipeline,
    video: Option<(gst_app::AppSrc, String)>,
    audio: Option<gst_app::AppSrc>,
    /// The current configuration's audio is what the audio branch decodes.
    audio_is_opus: bool,
}

/// Whether the audio branch plays `codec`: Opus and nothing else.
fn plays_audio(codec: &str) -> bool {
    codec.eq_ignore_ascii_case("opus")
}

impl Branches {
    fn new() -> Self {
        let pipeline = gst::Pipeline::with_name("photon-webtransport");
        let _ = pipeline.set_state(gst::State::Playing);
        Branches {
            pipeline,
            video: None,
            audio: None,
            audio_is_opus: false,
        }
    }

    fn video_caps(ack: &HelloAck) -> Result<gst::Caps, String> {
        use base64::Engine;
        let description = ack
            .video
            .description_b64
            .as_deref()
            .map(|d| base64::engine::general_purpose::STANDARD.decode(d))
            .transpose()
            .map_err(|e| e.to_string())?
            .ok_or("the hello_ack names no decoder configuration")?;
        let (media, format) = match ack.video.codec.as_str() {
            "h264" => ("video/x-h264", "avc"),
            "h265" | "hevc" => ("video/x-h265", "hvc1"),
            other => return Err(format!("no WebTransport decode path for {other}")),
        };
        Ok(gst::Caps::builder(media)
            .field("stream-format", format)
            .field("alignment", "au")
            .field("codec_data", gst::Buffer::from_slice(description))
            .build())
    }

    /// The `appsrc ! parse ! vtdec ! present tail` branch for `ack`'s codec.
    fn ensure_video(&mut self, ack: &HelloAck, ctx: &PumpContext) -> Result<(), String> {
        // The stream declares its codec, at the start and again on a codec switch. One this
        // client did not offer gets no caps, parser or decoder: the session falls back.
        if !ctx.advertised.allows(&ack.video.codec) {
            return Err(
                crate::advertised_codecs::OfferRefused::codec("video", &ack.video.codec)
                    .to_string(),
            );
        }
        let caps = Self::video_caps(ack)?;
        if let Some((src, codec)) = &self.video {
            if *codec == ack.video.codec {
                src.set_caps(Some(&caps));
                return Ok(());
            }
            return Err("a second standard codec in one session".into());
        }
        let codec = if ack.video.codec == "h264" {
            VideoCodec::H264
        } else {
            VideoCodec::H265
        };
        let src = bounded_appsrc(&caps, VIDEO_QUEUE_BYTES);
        let parse = gst::ElementFactory::make(if codec == VideoCodec::H264 {
            "h264parse"
        } else {
            "h265parse"
        })
        .build()
        .map_err(|e| e.to_string())?;
        let decoder = apple::make_video_decoder(codec).map_err(|e| e.to_string())?;
        let tail = apple::attach_video_tail(VideoTailContext {
            latency: ctx.latency.clone(),
            cpu_maps: Arc::new(AtomicU64::new(0)),
            telemetry: Some(ctx.telemetry.clone()),
            native_surface_supported: ctx.native_surface_supported,
            present_pacer: ctx.pacer.clone(),
            fatal_tx: ctx.fatal_tx.clone(),
            decoded_at: Arc::new(Mutex::new(DecodeStarts::default())),
            decoded_seq: Arc::new(Mutex::new(DecodeStarts::default())),
            capture_times: Arc::new(Mutex::new(CaptureTimes::default())),
        })
        .map_err(|e| e.to_string())?;
        let mut chain: Vec<gst::Element> = vec![src.clone().upcast(), parse, decoder];
        chain.extend(tail);
        self.pipeline.add_many(&chain).map_err(|e| e.to_string())?;
        gst::Element::link_many(&chain).map_err(|e| e.to_string())?;
        for element in &chain {
            element
                .sync_state_with_parent()
                .map_err(|e| e.to_string())?;
        }
        ctx.telemetry.event(CandidateEvent::DecoderObserved {
            factory: apple::video_decoder_name(codec).to_owned(),
            hardware: apple::video_decoder_is_hardware(codec),
        });
        self.video = Some((src, ack.video.codec.clone()));
        Ok(())
    }

    /// Where the stream's audio packets go, or `None` while its codec is not the branch's.
    fn audio_input(&self) -> Option<&gst_app::AppSrc> {
        self.audio.as_ref().filter(|_| self.audio_is_opus)
    }

    /// The Opus branch, when the stream's audio is Opus. Any other declared codec gets none, and
    /// silences one already built: the session goes on without sound.
    fn ensure_audio(&mut self, codec: &str, held: &Arc<AtomicBool>) -> Result<(), String> {
        self.audio_is_opus = plays_audio(codec);
        if !self.audio_is_opus {
            return Err(crate::advertised_codecs::OfferRefused::codec("audio", codec).to_string());
        }
        if self.audio.is_some() {
            return Ok(());
        }
        let caps = gst::Caps::builder("audio/x-opus")
            .field("channel-mapping-family", 0i32)
            .field("channels", 2i32)
            .field("rate", 48_000i32)
            .build();
        let src = bounded_appsrc(&caps, AUDIO_QUEUE_BYTES);
        let depths = crate::delay_budget::DelayBudget::new(Default::default()).initial();
        let make = |name: &str| {
            gst::ElementFactory::make(name)
                .build()
                .map_err(|e| e.to_string())
        };
        let dec = make("opusdec")?;
        if dec.find_property("plc").is_some() {
            dec.set_property("plc", true);
        }
        let queue = make("queue")?;
        // The hold, as the WebRTC branch does it: every buffer the queue hands the sink is
        // silence while it lasts, so decoding goes on and a release is heard at once.
        let hold = held.clone();
        if let Some(pad) = queue.static_pad("src") {
            pad.add_probe(gst::PadProbeType::BUFFER, move |pad, info| {
                if hold.load(Ordering::Relaxed) {
                    super::audio::silence_buffer(pad, info);
                }
                gst::PadProbeReturn::Ok
            });
        }
        let chain: Vec<gst::Element> = vec![
            src.clone().upcast(),
            dec,
            make("audioconvert")?,
            make("audioresample")?,
            queue.clone(),
            apple::build_audio_sink(None, &depths).map_err(|e| e.to_string())?,
        ];
        self.pipeline.add_many(&chain).map_err(|e| e.to_string())?;
        gst::Element::link_many(&chain).map_err(|e| e.to_string())?;
        for element in &chain {
            element
                .sync_state_with_parent()
                .map_err(|e| e.to_string())?;
        }
        self.audio = Some(src);
        Ok(())
    }
}

impl Drop for Branches {
    fn drop(&mut self) {
        let _ = self.pipeline.set_state(gst::State::Null);
    }
}

fn set_outcome(ctx: &PumpContext, outcome: WtOutcome) {
    if let Ok(mut slot) = ctx.outcome.lock() {
        slot.get_or_insert(outcome);
    }
}

fn pump(
    target: WtTarget,
    options: WtOptions,
    mut commands: mpsc::UnboundedReceiver<WtCommand>,
    mut ctx: PumpContext,
) {
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            return set_outcome(
                &ctx,
                WtOutcome::Fallback {
                    reason: "internal",
                    cause: e.to_string(),
                },
            );
        }
    };
    // The session runs on its own thread and runtime: a slow decode or a GStreamer push here
    // never delays its datagrams or timers. PyroWave frames come through a latest-frame slot.
    let slot = FrameSlot::default();
    let options = WtOptions {
        frame_slot: Some(slot.clone()),
        ..options
    };
    let mut handle = match session::spawn_thread(target, options) {
        Ok(h) => h,
        Err(e) => {
            return set_outcome(
                &ctx,
                WtOutcome::Fallback {
                    reason: "internal",
                    cause: format!("the WebTransport session thread: {e}"),
                },
            );
        }
    };
    let stop = ctx.stop.clone();
    let outcome = ctx.outcome.clone();
    runtime.block_on(async move {
        let mut pyro: Option<PyroOut> = None;
        let mut health = PyroHealth::default();
        let (gpu_tx, mut gpu_rx) = mpsc::unbounded_channel::<GpuDone>();
        let mut in_flight = 0usize;
        let mut commands_open = true;
        // (when, cumulative bytes) of the last stats, for the receive rate.
        let mut last_bytes: Option<(Instant, u64)> = None;
        let mut branches = Branches::new();
        let mut announced = false;
        let mut audio_lost = false;
        let mut fatal_rx = ctx.fatal_rx.take().expect("set at start");
        let mut watchdog = tokio::time::interval(Duration::from_millis(250));
        // (first access unit of this configuration, frames decoded before it)
        let mut standard_since: Option<(Instant, u64)> = None;
        let decoded = |ctx: &PumpContext| ctx.latency.lock().map(|l| l.frames()).unwrap_or(0);
        loop {
            match health.poll(Instant::now()) {
                PyroAction::None => {}
                PyroAction::CodecFallback => {
                    let _ = handle.commands.send(WtCommand::CodecFallback("decode_error".into()));
                }
                PyroAction::Fallback => {
                    set_outcome(&ctx, WtOutcome::Fallback {
                        reason: "decode_error",
                        cause: "the PyroWave configuration cannot be decoded and the agent kept it".into(),
                    });
                    let _ = handle.commands.send(WtCommand::Close);
                }
            }
            tokio::select! {
                () = slot.ready(), if in_flight < MAX_IN_FLIGHT => {
                    submit_ready(&slot, &mut pyro, &mut in_flight, &gpu_tx, &mut health, &ctx.telemetry);
                }
                Some(done) = gpu_rx.recv() => {
                    in_flight = in_flight.saturating_sub(1);
                    match done.result {
                        Ok(gpu_ms) => {
                            health.decoded();
                            ctx.telemetry.metric(MetricName::DecodeMs, MeasurementSource::CandidateInternal, gpu_ms);
                            ctx.telemetry.metric(MetricName::FramesDecoded, MeasurementSource::CandidateInternal, 1.0);
                            let now = Instant::now();
                            ctx.pacer.push(PresentFrame {
                                surface: FrameSurface::CvPixelBuffer(done.frame),
                                colorimetry: FrameColorimetry {
                                    matrix: ColorMatrix::Bt709,
                                    range: if done.full_range { ColorRange::Full } else { ColorRange::Limited },
                                    transfer: ColorTransfer::Sdr,
                                    bit_depth: 8,
                                },
                                timings: FrameTimings { decoded_at: now, queued_at: now, capture_ntp64: None },
                            });
                        }
                        Err(e) => {
                            crate::log_line!("photon-webtransport: PyroWave decode failed: {e}");
                            health.decode_failed(Instant::now());
                        }
                    }
                    submit_ready(&slot, &mut pyro, &mut in_flight, &gpu_tx, &mut health, &ctx.telemetry);
                }
                Some(fatal) = fatal_rx.recv() => {
                    if branches.video.is_some() {
                        set_outcome(&ctx, WtOutcome::Fallback { reason: "decode_error", cause: fatal.to_string() });
                        let _ = handle.commands.send(WtCommand::Close);
                    }
                }
                _ = watchdog.tick() => {
                    if let Some((since, before)) = standard_since {
                        if decoded(&ctx) > before {
                            standard_since = None;
                        } else if since.elapsed() >= STANDARD_DECODE_DEADLINE {
                            standard_since = None;
                            set_outcome(&ctx, WtOutcome::Fallback {
                                reason: "decoder_unsupported",
                                cause: "no frame decoded from the WebTransport access units".into(),
                            });
                            let _ = handle.commands.send(WtCommand::Close);
                        }
                    }
                }
                // A dropped sender closes the session once; the latch stops a closed channel from
                // winning every select.
                cmd = commands.recv(), if commands_open => match cmd {
                    Some(c) => { let _ = handle.commands.send(c); }
                    None => {
                        commands_open = false;
                        let _ = handle.commands.send(WtCommand::Close);
                    }
                },
                ev = handle.events.recv() => {
                    let Some(ev) = ev else { break };
                    match ev {
                        WtEvent::Configured(ack) => {
                            if !announced {
                                announced = true;
                                let sound = ack.audio.as_ref().is_some_and(|audio| plays_audio(&audio.codec));
                                announce(&ctx, sound);
                            }
                            ctx.telemetry.event(CandidateEvent::Diagnostic {
                                message: format!(
                                    "webtransport: configuration {} {} {}x{}@{}{}",
                                    ack.config_id, ack.video.codec, ack.video.width, ack.video.height, ack.video.fps,
                                    ack.codec_switch_reason.as_deref().map(|r| format!(" ({r})")).unwrap_or_default()
                                ),
                            });
                            let mime = if ack.is_pyrowave() { "video/pyrowave".to_owned() } else { format!("video/{}", ack.video.codec.to_uppercase()) };
                            ctx.telemetry.event(CandidateEvent::DecodedCodec { mime_type: mime, h264_profile: None });
                            if ack.is_pyrowave() {
                                match PyroOut::new(&ack, ctx.max_pixels) {
                                    Ok(p) => {
                                        pyro = Some(p);
                                        health.configured(ack.config_id, true, Instant::now());
                                    }
                                    Err(e) => {
                                        crate::log_line!("photon-webtransport: PyroWave decoder setup failed: {e}");
                                        pyro = None;
                                        health.configured(ack.config_id, false, Instant::now());
                                    }
                                }
                            } else {
                                pyro = None;
                                health.left_pyrowave();
                                if let Err(e) = branches.ensure_video(&ack, &ctx) {
                                    set_outcome(&ctx, WtOutcome::Fallback { reason: "decoder_unsupported", cause: e });
                                    let _ = handle.commands.send(WtCommand::Close);
                                }
                            }
                            if let Some(audio) = &ack.audio {
                                // Audio never ends the session.
                                let branch = branches.ensure_audio(&audio.codec, &ctx.audio_held);
                                report_audio(&ctx, &mut audio_lost, branch);
                            }
                        }
                        // The pump gives the session a frame slot, so frames never come as events.
                        WtEvent::PyroWave(_) => {}
                        WtEvent::AccessUnit(au) => {
                            if standard_since.is_none() && decoded(&ctx) == 0 {
                                standard_since = Some((Instant::now(), 0));
                            }
                            if let Some((src, _)) = &branches.video {
                                if src.push_buffer(gst::Buffer::from_mut_slice(au.data)).is_err() {
                                    let _ = handle.commands.send(WtCommand::DecoderReset);
                                }
                            }
                        }
                        WtEvent::Audio(packet) => {
                            if let Some(src) = branches.audio_input() {
                                let _ = src.push_buffer(gst::Buffer::from_mut_slice(packet.opus));
                            }
                        }
                        // The HUD's latency and bitrate, as the WebRTC engine reports them: the
                        // control stream's ping round trip, and the receive rate from the bytes
                        // counter differenced between two stats.
                        WtEvent::Pong { rtt, .. } => report_pong(&ctx.telemetry, rtt),
                        WtEvent::Stats(stats) => {
                            let now = Instant::now();
                            if let Some((at, bytes)) = last_bytes {
                                let secs = now.duration_since(at).as_secs_f64();
                                if stats.bytes >= bytes && secs > 0.0 {
                                    let kbps = (stats.bytes - bytes) as f64 * 8.0 / secs / 1000.0;
                                    ctx.telemetry.metric(MetricName::ReceivedBitrateKbps, MeasurementSource::CandidateInternal, kbps);
                                }
                            }
                            last_bytes = Some((now, stats.bytes));
                        }
                        WtEvent::Closed(close) => {
                            let outcome = match close.fallback_reason() {
                                Some(reason) if !ctx.stop.load(Ordering::SeqCst) => WtOutcome::Fallback { reason, cause: format!("{close:?}") },
                                _ => WtOutcome::Ended(close),
                            };
                            set_outcome(&ctx, outcome);
                            break;
                        }
                    }
                }
            }
        }
    });
    // The events channel ended without a `Closed` (the session thread died): fall back unless
    // the user was already stopping. `set_outcome` keeps an outcome already recorded.
    let last = if stop.load(Ordering::SeqCst) {
        WtOutcome::Ended(WtClose::ClientClosed)
    } else {
        WtOutcome::Fallback {
            reason: "internal",
            cause: "the WebTransport session ended without closing".into(),
        }
    };
    if let Ok(mut slot) = outcome.lock() {
        slot.get_or_insert(last);
    };
}

/// Submits the frames waiting in `slot`, up to [`MAX_IN_FLIGHT`] decodes. A frame of another
/// configuration, or one with no decoder, is dropped.
fn submit_ready(
    slot: &FrameSlot,
    pyro: &mut Option<PyroOut>,
    in_flight: &mut usize,
    gpu_tx: &mpsc::UnboundedSender<GpuDone>,
    health: &mut PyroHealth,
    telemetry: &CandidateTelemetry,
) {
    while *in_flight < MAX_IN_FLIGHT {
        let Some(frame) = slot.take() else { return };
        let Some(p) = pyro.as_mut().filter(|p| p.config_id == frame.config_id) else {
            continue;
        };
        if let Some(capture) = p.capture.as_mut() {
            capture.frame(&frame.upload);
        }
        // The receive hold: first datagram to decode, PyroWave's jitter buffer.
        let held_ms = frame.first_arrival.elapsed().as_secs_f64() * 1000.0;
        telemetry.metric(
            MetricName::JitterHeldMs,
            MeasurementSource::CandidateInternal,
            held_ms,
        );
        match p.submit(&frame.upload, gpu_tx) {
            Ok(()) => *in_flight += 1,
            Err(e) => {
                crate::log_line!("photon-webtransport: PyroWave decode failed: {e}");
                health.decode_failed(Instant::now());
            }
        }
    }
}

/// Tell policy, once, that the session has no sound, as the WebRTC engine does for its audio peer,
/// and that it has it again when a later configuration's audio can be played.
fn report_audio(ctx: &PumpContext, lost: &mut bool, branch: Result<(), String>) {
    let t = &ctx.telemetry;
    match branch {
        Ok(()) if std::mem::take(lost) => announce_audio(t),
        Ok(()) => {}
        Err(e) => {
            crate::log_line!("photon-webtransport: audio branch failed: {e}");
            if !std::mem::replace(lost, true) {
                t.event(CandidateEvent::Diagnostic {
                    message: format!("webtransport audio failed: {e}"),
                });
                t.event(CandidateEvent::RecoveryExhausted {
                    peer: PeerConnection::Audio,
                    attempts: 0,
                });
            }
        }
    }
}

fn announce_audio(t: &CandidateTelemetry) {
    t.event(CandidateEvent::PeerConnected {
        peer: PeerConnection::Audio,
    });
    t.event(CandidateEvent::TrackReady {
        track: TrackKind::Audio,
    });
}

/// The loader's signals, in the terms the WebRTC engine reports them: the transport is up, both
/// media paths are connected and have tracks, and input is ready (reliable and ordered, the
/// control stream). The first presented frame follows from the present path itself.
fn announce(ctx: &PumpContext, audio: bool) {
    let t = &ctx.telemetry;
    t.event(CandidateEvent::SignalingOpened);
    t.event(CandidateEvent::PeerConnected {
        peer: PeerConnection::Video,
    });
    t.event(CandidateEvent::TrackReady {
        track: TrackKind::Video,
    });
    if audio {
        announce_audio(t);
    }
    t.event(CandidateEvent::InputChannelReady {
        ordered: true,
        reliable: true,
    });
}

#[cfg(test)]
mod health_tests {
    use super::*;

    #[test]
    fn a_broken_pyrowave_config_asks_once_then_falls_back_at_the_deadline() {
        let t = Instant::now();
        let mut h = PyroHealth::default();
        h.configured(0, true, t);
        assert_eq!(h.poll(t), PyroAction::None);
        h.decode_failed(t);
        assert_eq!(h.poll(t), PyroAction::CodecFallback);
        assert_eq!(h.poll(t + Duration::from_secs(1)), PyroAction::None);
        // A later failure does not move the clock.
        h.decode_failed(t + Duration::from_secs(2));
        assert_eq!(h.poll(t + PYROWAVE_FALLBACK_DEADLINE), PyroAction::Fallback);
        assert_eq!(h.poll(t + PYROWAVE_FALLBACK_DEADLINE), PyroAction::None);
    }

    #[test]
    fn a_decoder_that_fails_to_build_falls_back_unless_the_agent_switches() {
        let t = Instant::now();
        let mut h = PyroHealth::default();
        h.configured(0, false, t);
        assert_eq!(h.poll(t), PyroAction::CodecFallback);
        h.left_pyrowave();
        assert_eq!(h.poll(t + PYROWAVE_FALLBACK_DEADLINE), PyroAction::None);

        // A new PyroWave configuration asks again, and a good decode clears it.
        h.configured(1, false, t);
        assert_eq!(h.poll(t), PyroAction::CodecFallback);
        h.configured(2, false, t);
        assert_eq!(h.poll(t), PyroAction::CodecFallback);
        h.decoded();
        assert_eq!(h.poll(t + PYROWAVE_FALLBACK_DEADLINE), PyroAction::None);
    }

    /// The WebTransport appsrcs are bounded and drop their oldest buffers, never blocking.
    #[test]
    fn the_appsrcs_are_bounded_and_leak_the_oldest() {
        gst::init().unwrap();
        let caps = gst::Caps::builder("audio/x-opus").build();
        let src = bounded_appsrc(&caps, AUDIO_QUEUE_BYTES);
        assert_eq!(src.max_bytes(), AUDIO_QUEUE_BYTES);
        assert_eq!(src.leaky_type(), gst_app::AppLeakyType::Downstream);
        assert!(!src.property::<bool>("block"));
        assert!(src.is_live());
    }

    /// A repeated `hello_ack` for the same configuration does not restart the failure clock
    /// or the request: the fallback still comes at the deadline from the first failure.
    #[test]
    fn a_repeated_hello_ack_keeps_the_failure_deadline() {
        let t = Instant::now();
        let mut h = PyroHealth::default();
        h.configured(4, false, t);
        assert_eq!(h.poll(t), PyroAction::CodecFallback);
        let later = t + Duration::from_secs(2);
        h.configured(4, false, later);
        assert_eq!(h.poll(later), PyroAction::None, "not asked again");
        h.configured(4, true, later);
        assert_eq!(h.poll(t + PYROWAVE_FALLBACK_DEADLINE), PyroAction::Fallback);
    }
}

/// A reply on the control stream: the HUD's round trip, and the session's transport heard
/// (`MetricName::VideoPeerHeard`, what policy's `Playing` stall clock reads).
fn report_pong(telemetry: &CandidateTelemetry, rtt: Duration) {
    telemetry.metric(
        MetricName::InputRttMs,
        MeasurementSource::CandidateInternal,
        rtt.as_secs_f64() * 1000.0,
    );
    telemetry.metric(
        MetricName::VideoPeerHeard,
        MeasurementSource::CandidateInternal,
        1.0,
    );
}

/// The candidate end to end against the scripted agent (feature `webtransport-agent`): a
/// headless attach over WebTransport plays PyroWave, and a connection that cannot be trusted
/// falls back to WebRTC with the contract's reason.
#[cfg(all(test, feature = "webtransport-agent"))]
mod tests {
    use crate::timing::Duration;

    use crate::advertised_codecs::{AdvertisedCodecs, OfferRefused};
    use crate::media_candidate::{
        CandidateCommand, CandidateRuntime, MediaCandidate, NativeSurface,
    };
    use crate::media_gstreamer::GstreamerCandidate;
    use crate::player::{MediaSession, SignalingCoordinates, StreamDescription};
    use crate::webtransport::agent::{self, AgentScript, AgentVideo};

    use super::*;
    use crate::player::WebTransportCoordinates;

    const TOKEN: &str = "t";

    fn agent_video() -> AgentVideo {
        let file = std::fs::read(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("testdata/pyrowave/detail_320x192_hi.pwv1"),
        )
        .unwrap();
        let (_, frames) = crate::pyrowave::parse_pwv1(&file).unwrap();
        AgentVideo::PyroWave {
            pwv1_header: file[..24].to_vec(),
            frames: vec![frames[0].to_vec()],
        }
    }

    fn session(coords: WebTransportCoordinates) -> MediaSession {
        MediaSession {
            session_id: uuid::Uuid::nil(),
            signaling: SignalingCoordinates {
                url: "ws://127.0.0.1:9/signal".into(),
                token: "s".into(),
                ice_servers: vec![],
            },
            stream: StreamDescription {
                width: 320,
                height: 192,
                fps: 60,
                bitrate_kbps: 8000,
                codec: None,
                microphone_granted: false,
                rungs: vec![],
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
            webtransport: Some(coords),
            advertised_codecs: Default::default(),
            udp_relays_only: false,
        }
    }

    fn candidate() -> GstreamerCandidate {
        let mut c = GstreamerCandidate::new();
        c.configure(CandidateRuntime {
            surface: NativeSurface::headless(320, 192),
            clock: Arc::new(crate::media_gstreamer::tests::FixedClock),
            config: Default::default(),
        })
        .unwrap();
        c
    }

    fn drain_until(
        c: &mut GstreamerCandidate,
        timeout: Duration,
        mut done: impl FnMut(&[CandidateEvent]) -> bool,
    ) -> Vec<CandidateEvent> {
        let deadline = Instant::now() + timeout;
        let mut events = Vec::new();
        while Instant::now() < deadline && !done(&events) {
            events.extend(c.drain().events);
            std::thread::sleep(Duration::from_millis(20));
        }
        events
    }

    #[test]
    fn a_webtransport_attach_plays_pyrowave_headless() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let mut script = AgentScript::new(TOKEN, &uuid::Uuid::nil().to_string(), agent_video());
        script.audio = false;
        let agent = agent::start(rt.handle(), script, 0).unwrap();
        let mut c = candidate();
        c.execute(CandidateCommand::Attach(session(WebTransportCoordinates {
            url: agent.url(),
            token: TOKEN.into(),
            cert_hashes: vec![("sha-256".into(), agent.cert_hash_b64())],
        })))
        .unwrap();
        let events = drain_until(&mut c, Duration::from_secs(10), |ev| {
            ev.iter().any(|e| matches!(e, CandidateEvent::FirstFrame))
        });
        assert!(events
            .iter()
            .any(|e| matches!(e, CandidateEvent::SignalingOpened)));
        assert!(events
            .iter()
            .any(|e| matches!(e, CandidateEvent::InputChannelReady { reliable: true, .. })));
        assert!(
            events.iter().any(|e| matches!(e, CandidateEvent::DecodedCodec { mime_type, .. } if mime_type == "video/pyrowave")),
            "{events:?}"
        );
        assert!(
            events
                .iter()
                .any(|e| matches!(e, CandidateEvent::FirstFrame)),
            "{events:?}"
        );
        assert!(!events
            .iter()
            .any(|e| matches!(e, CandidateEvent::TransportFallback { .. })));
        // The HUD's series: decoded frames, the control stream's round trip, the receive rate.
        let want = [
            MetricName::FramesDecoded,
            MetricName::InputRttMs,
            MetricName::ReceivedBitrateKbps,
            MetricName::JitterHeldMs,
        ];
        let mut seen = std::collections::HashSet::new();
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline && !want.iter().all(|m| seen.contains(m)) {
            seen.extend(c.drain().metrics.into_iter().map(|m| m.name));
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(want.iter().all(|m| seen.contains(m)), "{seen:?}");
        // The loader's hold reaches the WebTransport engine, not the WebRTC session it lacks.
        c.execute(CandidateCommand::HoldStreamAudio(true)).unwrap();
        c.execute(CandidateCommand::HoldStreamAudio(false)).unwrap();
        c.execute(CandidateCommand::SendInput(
            br#"{"t":"k","code":30,"pressed":true}"#.to_vec(),
        ))
        .unwrap();
        let log = agent.log_once(|log| !log.inputs.is_empty());
        assert_eq!(log.inputs.len(), 1);
        c.execute(CandidateCommand::Stop).unwrap();
        let log = agent.log_once(|log| !log.byes.is_empty());
        assert_eq!(log.byes, vec!["client_closed".to_owned()]);
        // The goodbye comes behind the input on the same stream: that was the only one.
        assert_eq!(log.inputs.len(), 1);
    }

    /// #213 review, the WebTransport engine's side of policy's stall clocks, against the
    /// scripted agent:
    /// - its first attach reports no `AttachServed` (policy holds a first attach unproven until
    ///   its `FirstFrame` anyway);
    /// - a reply on the control stream is reported as the transport heard (`VideoPeerHeard`);
    /// - a `Reattach` while WebTransport is live replaces the run with WebRTC: it reports new
    ///   peer connections, and the WebTransport run is retired, so nothing it still reports
    ///   reaches policy as the new run heard.
    #[test]
    fn a_reattach_over_live_webtransport_retires_its_run_and_reports_new_peer_connections() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let mut script = AgentScript::new(TOKEN, &uuid::Uuid::nil().to_string(), agent_video());
        script.audio = false;
        let agent = agent::start(rt.handle(), script, 0).unwrap();
        let mut c = candidate();
        c.execute(CandidateCommand::Attach(session(WebTransportCoordinates {
            url: agent.url(),
            token: TOKEN.into(),
            cert_hashes: vec![("sha-256".into(), agent.cert_hash_b64())],
        })))
        .unwrap();
        let served = |events: &[CandidateEvent]| -> Vec<bool> {
            events
                .iter()
                .filter_map(|event| match event {
                    CandidateEvent::AttachServed {
                        new_peer_connections,
                    } => Some(*new_peer_connections),
                    _ => None,
                })
                .collect()
        };
        let heard = |metrics: &[crate::media_candidate::MetricSample]| {
            metrics
                .iter()
                .any(|sample| sample.name == MetricName::VideoPeerHeard)
        };
        let mut events = Vec::new();
        let mut was_heard = false;
        let deadline = Instant::now() + Duration::from_secs(15);
        while Instant::now() < deadline
            && !(was_heard
                && events
                    .iter()
                    .any(|e| matches!(e, CandidateEvent::FirstFrame)))
        {
            let output = c.drain();
            was_heard |= heard(&output.metrics);
            events.extend(output.events);
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(
            events
                .iter()
                .any(|e| matches!(e, CandidateEvent::FirstFrame)),
            "{events:?}"
        );
        assert!(was_heard, "a control-stream reply is the transport heard");
        assert_eq!(served(&events), Vec::<bool>::new(), "{events:?}");

        let webtransport_run = c.observer.clone().expect("the WebTransport run's observer");
        c.execute(CandidateCommand::Reattach {
            signaling: SignalingCoordinates {
                url: "ws://127.0.0.1:9/signal".into(),
                token: "fresh".into(),
                ice_servers: vec![],
            },
            mode: crate::media_candidate::ReattachMode::REQUEST_ALL,
        })
        .unwrap();
        assert!(c.wt.is_none(), "WebTransport is left");
        assert!(c.session.is_some(), "WebRTC started on the fresh token");
        assert_eq!(served(&c.drain().events), vec![true]);
        // What the replaced run still reports is not the WebRTC run's.
        webtransport_run.telemetry.metric(
            MetricName::VideoPeerHeard,
            MeasurementSource::CandidateInternal,
            1.0,
        );
        assert!(
            !heard(&c.drain().metrics),
            "the retired run's reply reached policy"
        );
        c.execute(CandidateCommand::Stop).unwrap();
    }

    /// A fallback past the launch token's TTL does not attach the dead token: it asks policy for
    /// fresh signaling and keeps the session, and the `Reattach` that brings it starts WebRTC.
    #[test]
    fn a_late_fallback_waits_for_fresh_signaling() {
        let mut c = candidate();
        c.attached = Some(session(WebTransportCoordinates {
            url: "https://127.0.0.1:9/wt".into(),
            token: TOKEN.into(),
            cert_hashes: vec![],
        }));
        let mut events = Vec::new();
        c.fall_back_to_webrtc("stream_lost", "late".into(), false, &mut events);
        assert!(
            matches!(
                events.as_slice(),
                [CandidateEvent::TransportFallback { reason, needs_signaling: true, .. }]
                    if reason == "stream_lost"
            ),
            "{events:?}"
        );
        assert!(c.session.is_none(), "the launch token is not used");
        let kept = c.attached.as_ref().expect("kept for the re-mint");
        assert!(kept.webtransport.is_none());
        assert_eq!(kept.signaling.token, "s");

        c.execute(CandidateCommand::Reattach {
            signaling: SignalingCoordinates {
                url: "ws://127.0.0.1:9/signal".into(),
                token: "fresh".into(),
                ice_servers: vec![],
            },
            mode: crate::media_candidate::ReattachMode::REQUEST_ALL,
        })
        .unwrap();
        assert!(c.session.is_some(), "WebRTC started on the fresh token");
        assert_eq!(c.attached.as_ref().unwrap().signaling.token, "fresh");
        // WebRTC after WebTransport is new peer connections, and the engine says so (#213).
        assert!(c.drain().events.contains(&CandidateEvent::AttachServed {
            new_peer_connections: true
        }));
        c.execute(CandidateCommand::Stop).unwrap();
    }

    /// Inside the TTL the engine attaches the launch's signaling itself.
    #[test]
    fn an_early_fallback_attaches_the_launch_signaling() {
        let mut c = candidate();
        c.attached = Some(session(WebTransportCoordinates {
            url: "https://127.0.0.1:9/wt".into(),
            token: TOKEN.into(),
            cert_hashes: vec![],
        }));
        let mut events = Vec::new();
        c.fall_back_to_webrtc("connect_failed", "early".into(), true, &mut events);
        assert!(
            matches!(
                events.as_slice(),
                [CandidateEvent::TransportFallback {
                    needs_signaling: false,
                    ..
                }]
            ),
            "{events:?}"
        );
        assert!(c.session.is_some());
        assert!(c.drain().events.contains(&CandidateEvent::AttachServed {
            new_peer_connections: true
        }));
        c.execute(CandidateCommand::Stop).unwrap();
    }

    /// An agent that stops granting control-stream credit cannot hold `stop()`: it returns
    /// within its bound while the agent keeps the connection alive.
    #[test]
    fn stop_is_bounded_when_the_agent_grants_no_credit() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let mut script = AgentScript::new(TOKEN, &uuid::Uuid::nil().to_string(), agent_video());
        script.audio = false;
        script.stall_control = true;
        let agent = agent::start(rt.handle(), script, 0).unwrap();
        let coords = WebTransportCoordinates {
            url: agent.url(),
            token: TOKEN.into(),
            cert_hashes: vec![("sha-256".into(), agent.cert_hash_b64())],
        };
        let c = candidate();
        let runtime = c.runtime.clone().unwrap();
        let telemetry = c.telemetry(&runtime);
        let observer: Arc<dyn SessionObserver> = Arc::new(
            crate::media_gstreamer::CandidateObserver::new(telemetry.clone()),
        );
        let media = WtMedia::start(
            &session(coords),
            runtime.surface,
            observer,
            telemetry,
            runtime.config.clone(),
        )
        .unwrap();
        // Long enough for the 2 KiB window to run dry and the session to be mid-write.
        std::thread::sleep(Duration::from_millis(1500));
        let started = Instant::now();
        media.stop();
        assert!(
            started.elapsed() <= STOP_DEADLINE + Duration::from_millis(500),
            "stop took {:?}",
            started.elapsed()
        );
    }

    /// A standard-codec stream VideoToolbox cannot decode (here, opaque bytes) falls back
    /// instead of leaving the loader stalled.
    #[test]
    fn an_undecodable_standard_stream_falls_back() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let mut script = AgentScript::new(
            TOKEN,
            &uuid::Uuid::nil().to_string(),
            AgentVideo::Standard {
                codec: "h264".into(),
                frames: vec![vec![0x5a; 2000]],
                width: 320,
                height: 192,
            },
        );
        script.audio = false;
        let agent = agent::start(rt.handle(), script, 0).unwrap();
        let mut c = candidate();
        c.execute(CandidateCommand::Attach(session(WebTransportCoordinates {
            url: agent.url(),
            token: TOKEN.into(),
            cert_hashes: vec![("sha-256".into(), agent.cert_hash_b64())],
        })))
        .unwrap();
        let events = drain_until(&mut c, Duration::from_secs(12), |ev| {
            ev.iter()
                .any(|e| matches!(e, CandidateEvent::TransportFallback { .. }))
        });
        let reason = events.iter().find_map(|e| match e {
            CandidateEvent::TransportFallback { reason, .. } => Some(reason.clone()),
            _ => None,
        });
        assert!(
            matches!(
                reason.as_deref(),
                Some("decoder_unsupported" | "decode_error")
            ),
            "{events:?}"
        );
        c.execute(CandidateCommand::Stop).unwrap();
    }

    /// The pump's context for a session that offered `advertised`, with nothing presenting.
    fn pump_context(advertised: AdvertisedCodecs) -> PumpContext {
        let output = Arc::new(Mutex::new(
            crate::media_candidate::CandidateOutput::default(),
        ));
        let (fatal_tx, fatal_rx) = mpsc::unbounded_channel();
        PumpContext {
            telemetry: CandidateTelemetry {
                output,
                runtime: CandidateRuntime {
                    surface: NativeSurface::headless(320, 192),
                    clock: Arc::new(crate::media_gstreamer::tests::FixedClock),
                    config: Default::default(),
                },
                observed: Default::default(),
                discarded: Default::default(),
                retired: Default::default(),
                replaced: Default::default(),
                displaced: Default::default(),
            },
            pacer: PresentPacer::default(),
            latency: Arc::new(Mutex::new(LatencyInstrument::new())),
            native_surface_supported: true,
            fatal_tx,
            outcome: Default::default(),
            stop: Default::default(),
            max_pixels: 320 * 192,
            fatal_rx: Some(fatal_rx),
            audio_held: Default::default(),
            advertised: advertised.for_webtransport(),
        }
    }

    fn declares(codec: &str) -> HelloAck {
        serde_json::from_value(serde_json::json!({
            "wt_proto": 1,
            "config_id": 1,
            "video": {"codec": codec, "description_b64": "AWQAKv/hAAA=", "width": 320,
                      "height": 192, "fps": 60},
        }))
        .unwrap()
    }

    /// Audio that cannot be played is reported once, as the WebRTC engine reports it, and so is its
    /// return.
    #[test]
    fn audio_that_cannot_be_played_is_reported_once() {
        let ctx = pump_context(AdvertisedCodecs::default());
        let mut lost = false;
        let refused = || Err(OfferRefused::codec("audio", "aac").to_string());
        for branch in [Ok(()), refused(), refused(), Ok(()), Ok(()), refused()] {
            report_audio(&ctx, &mut lost, branch);
        }
        let events = std::mem::take(&mut ctx.telemetry.output.lock().unwrap().events);
        let told: Vec<_> = events
            .iter()
            .filter_map(|event| match event {
                CandidateEvent::RecoveryExhausted {
                    peer: PeerConnection::Audio,
                    attempts: 0,
                } => Some("lost"),
                CandidateEvent::PeerConnected {
                    peer: PeerConnection::Audio,
                } => Some("back"),
                _ => None,
            })
            .collect();
        assert_eq!(told, ["lost", "back", "lost"], "{events:?}");
        assert!(events.iter().any(|event| matches!(
            event,
            CandidateEvent::Diagnostic { message } if message.contains("the host offered audio as aac")
        )));
    }

    /// A stream whose declared codec this client did not offer gets no element, at the start or
    /// on a switch from one it did. AV1 is never offered on this transport.
    #[test]
    fn a_stream_is_built_only_for_a_codec_this_client_offered() {
        crate::media_gstreamer::initialize_gstreamer().unwrap();
        let all = AdvertisedCodecs {
            h264: true,
            hevc: true,
            av1: true,
        };
        for (codec, advertised) in [
            ("h264", AdvertisedCodecs { h264: false, ..all }),
            ("h265", AdvertisedCodecs { hevc: false, ..all }),
            ("hevc", AdvertisedCodecs { hevc: false, ..all }),
            ("av1", all),
        ] {
            let ctx = pump_context(advertised);
            let mut branches = Branches::new();
            assert_eq!(
                branches.ensure_video(&declares(codec), &ctx),
                Err(OfferRefused::codec("video", codec).to_string()),
                "{codec}"
            );
            assert!(branches.video.is_none(), "{codec}");
            assert!(branches.pipeline.children().is_empty(), "{codec}");
        }
        // The codecs it did offer are not refused. What VideoToolbox then makes of them is
        // the machine's business, so only the refusal is ruled out.
        for (codec, other) in [("h264", "h265"), ("h265", "h264")] {
            let ctx = pump_context(AdvertisedCodecs {
                h264: codec == "h264",
                hevc: codec == "h265",
                av1: false,
            });
            let mut branches = Branches::new();
            if let Err(error) = branches.ensure_video(&declares(codec), &ctx) {
                assert_ne!(error, OfferRefused::codec("video", codec).to_string());
            }
            let built = branches.pipeline.children().len();
            assert_eq!(
                branches.ensure_video(&declares(other), &ctx),
                Err(OfferRefused::codec("video", other).to_string()),
                "a switch from {codec} to {other}"
            );
            assert_eq!(branches.pipeline.children().len(), built);
        }
    }

    /// The pump is given the session's own set, neither wider nor narrower: H.265 is played when
    /// that is what the session offered, and refused when it is not.
    #[test]
    fn the_pump_is_given_the_sessions_codecs() {
        crate::media_gstreamer::initialize_gstreamer().unwrap();
        let rt = tokio::runtime::Runtime::new().unwrap();
        let refusal = OfferRefused::codec("video", "h265").to_string();
        for offered in [true, false] {
            let mut script = AgentScript::new(
                TOKEN,
                &uuid::Uuid::nil().to_string(),
                AgentVideo::Standard {
                    codec: "h265".into(),
                    frames: vec![vec![0x5a; 2000]],
                    width: 320,
                    height: 192,
                },
            );
            script.audio = false;
            let agent = agent::start(rt.handle(), script, 0).unwrap();
            let mut attached = session(WebTransportCoordinates {
                url: agent.url(),
                token: TOKEN.into(),
                cert_hashes: vec![("sha-256".into(), agent.cert_hash_b64())],
            });
            attached.advertised_codecs = AdvertisedCodecs {
                h264: !offered,
                hevc: offered,
                av1: false,
            };
            let mut c = candidate();
            let runtime = c.runtime.clone().unwrap();
            let telemetry = c.telemetry(&runtime);
            let observer: Arc<dyn SessionObserver> = Arc::new(
                crate::media_gstreamer::CandidateObserver::new(telemetry.clone()),
            );
            // No PyroWave offered, so nothing here asks for a GPU.
            let media = WtMedia::start_offering(
                &attached,
                false,
                runtime.surface,
                observer,
                telemetry,
                runtime.config.clone(),
            )
            .unwrap();
            let cause = || match &*media.outcome.lock().unwrap() {
                Some(WtOutcome::Fallback { cause, .. }) => Some(cause.clone()),
                _ => None,
            };
            let events = drain_until(&mut c, Duration::from_secs(12), |events| {
                cause().is_some()
                    || events
                        .iter()
                        .any(|e| matches!(e, CandidateEvent::DecoderObserved { .. }))
            });
            let refused = cause() == Some(refusal.clone());
            assert_eq!(
                refused,
                !offered,
                "offered {offered}: {:?} {events:?}",
                cause()
            );
            media.stop();
        }
    }

    /// A stream whose audio is declared as another codec is announced without sound: no audio peer
    /// connection and no audio track, and the loss is reported.
    #[test]
    fn audio_that_is_not_opus_is_never_announced() {
        crate::media_gstreamer::initialize_gstreamer().unwrap();
        let rt = tokio::runtime::Runtime::new().unwrap();
        let mut script = AgentScript::new(
            TOKEN,
            &uuid::Uuid::nil().to_string(),
            AgentVideo::Standard {
                codec: "h265".into(),
                frames: vec![vec![0x5a; 2000]],
                width: 320,
                height: 192,
            },
        );
        script.audio_codec = "aac".into();
        let agent = agent::start(rt.handle(), script, 0).unwrap();
        let mut attached = session(WebTransportCoordinates {
            url: agent.url(),
            token: TOKEN.into(),
            cert_hashes: vec![("sha-256".into(), agent.cert_hash_b64())],
        });
        attached.advertised_codecs = AdvertisedCodecs {
            h264: false,
            hevc: true,
            av1: false,
        };
        let mut c = candidate();
        let runtime = c.runtime.clone().unwrap();
        let telemetry = c.telemetry(&runtime);
        let observer: Arc<dyn SessionObserver> = Arc::new(
            crate::media_gstreamer::CandidateObserver::new(telemetry.clone()),
        );
        // No PyroWave offered, so nothing here asks for a GPU.
        let media = WtMedia::start_offering(
            &attached,
            false,
            runtime.surface,
            observer,
            telemetry,
            runtime.config.clone(),
        )
        .unwrap();
        let lost = |event: &CandidateEvent| {
            matches!(
                event,
                CandidateEvent::RecoveryExhausted {
                    peer: PeerConnection::Audio,
                    ..
                }
            )
        };
        let events = drain_until(&mut c, Duration::from_secs(12), |events| {
            events.iter().any(lost)
        });
        media.stop();
        assert_eq!(
            events.iter().filter(|event| lost(event)).count(),
            1,
            "{events:?}"
        );
        assert!(
            events.iter().any(|event| matches!(
                event,
                CandidateEvent::PeerConnected {
                    peer: PeerConnection::Video
                }
            )),
            "{events:?}"
        );
        assert!(
            !events.iter().any(|event| matches!(
                event,
                CandidateEvent::PeerConnected {
                    peer: PeerConnection::Audio
                } | CandidateEvent::TrackReady {
                    track: TrackKind::Audio
                }
            )),
            "{events:?}"
        );
    }

    /// The audio branch is Opus or nothing, and stops being fed when the stream's audio changes.
    #[test]
    fn the_audio_branch_is_built_for_opus_alone() {
        crate::media_gstreamer::initialize_gstreamer().unwrap();
        let held = Arc::new(AtomicBool::new(false));
        let mut branches = Branches::new();
        for codec in ["aac", "", "opus/48000"] {
            assert_eq!(
                branches.ensure_audio(codec, &held),
                Err(OfferRefused::codec("audio", codec).to_string())
            );
            assert!(
                branches.audio.is_none() && !branches.audio_is_opus,
                "{codec:?}"
            );
            assert!(branches.pipeline.children().is_empty(), "{codec:?}");
        }
        // A branch already built (stood in for here: a sound device is the machine's business).
        branches.audio = Some(gst_app::AppSrc::builder().build());
        for _ in 0..2 {
            branches.ensure_audio("Opus", &held).unwrap();
            assert!(
                branches.audio_input().is_some(),
                "fed, and again after a switch back"
            );
            branches.ensure_audio("aac", &held).unwrap_err();
            assert!(branches.audio_input().is_none(), "it is fed nothing more");
        }
    }

    /// The whole attach: a host that declares H.265 to a session that offered H.264 is left for
    /// WebRTC, where the same codecs hold, and no decoder is reported.
    #[test]
    fn a_declared_codec_this_client_did_not_offer_falls_back() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let mut script = AgentScript::new(
            TOKEN,
            &uuid::Uuid::nil().to_string(),
            AgentVideo::Standard {
                codec: "h265".into(),
                frames: vec![vec![0x5a; 2000]],
                width: 320,
                height: 192,
            },
        );
        script.audio = false;
        let agent = agent::start(rt.handle(), script, 0).unwrap();
        let mut c = candidate();
        c.execute(CandidateCommand::Attach(session(WebTransportCoordinates {
            url: agent.url(),
            token: TOKEN.into(),
            cert_hashes: vec![("sha-256".into(), agent.cert_hash_b64())],
        })))
        .unwrap();
        let events = drain_until(&mut c, Duration::from_secs(12), |ev| {
            ev.iter()
                .any(|e| matches!(e, CandidateEvent::TransportFallback { .. }))
        });
        assert!(
            events.iter().any(|e| matches!(
                e,
                CandidateEvent::TransportFallback { reason, cause, .. }
                    if reason == "decoder_unsupported"
                        && *cause == OfferRefused::codec("video", "h265").to_string()
            )),
            "{events:?}"
        );
        assert!(
            !events
                .iter()
                .any(|e| matches!(e, CandidateEvent::DecoderObserved { .. })),
            "{events:?}"
        );
        c.execute(CandidateCommand::Stop).unwrap();
    }

    #[test]
    fn an_untrusted_connection_falls_back_to_webrtc() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let agent = agent::start(
            rt.handle(),
            AgentScript::new(TOKEN, &uuid::Uuid::nil().to_string(), agent_video()),
            0,
        )
        .unwrap();
        let mut c = candidate();
        c.execute(CandidateCommand::Attach(session(WebTransportCoordinates {
            url: agent.url(),
            token: TOKEN.into(),
            cert_hashes: vec![(
                "sha-256".into(),
                base64::Engine::encode(&base64::engine::general_purpose::STANDARD, [7u8; 32]),
            )],
        })))
        .unwrap();
        let events = drain_until(&mut c, Duration::from_secs(15), |ev| {
            ev.iter()
                .any(|e| matches!(e, CandidateEvent::TransportFallback { .. }))
        });
        let reason = events.iter().find_map(|e| match e {
            CandidateEvent::TransportFallback { reason, .. } => Some(reason.clone()),
            _ => None,
        });
        assert_eq!(reason.as_deref(), Some("connect_failed"), "{events:?}");
        c.execute(CandidateCommand::Stop).unwrap();
    }
}
