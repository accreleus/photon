//! Android platform adapter for the shared GStreamer media engine (ADR-0008 §2, #248).
//!
//! The engine in [`super`] is the one macOS, iOS, tvOS and Linux run. What Android does its own way:
//!
//! - **Decode.** `androidmedia`'s decoder cannot draw on an application's surface, so no decoder is
//!   part of the pipeline: the branch ends at parsed access units ([`branch`]), and they go to NDK
//!   `AMediaCodec` ([`codec`]) on a thread of its own ([`crate::media_android::decoder`]). The codec
//!   draws on the shell's surface itself; no decoded picture is ever in this process's memory.
//! - **The surface comes and goes** while the session runs, with the app and with the view. A
//!   [`AndroidSurfaceTarget`] is a place to get one, and [`crate::media_android::decode_loop`] has
//!   the rules for the time without.
//! - **Which decoder.** Android lists many, and a list is what a vendor wrote. A decoder is used, and
//!   reported to the server, once it has decoded a fixture of core's ([`decode_support`]).
//! - **Start-up.** GStreamer is started from here, without its Java class, once the shell has said
//!   where the app keeps its files ([`prepare`]). `gst::init` finds the plugins that are linked into
//!   `libgstreamer_android.so` by itself.
//! - **Sound** goes out through OpenSL ES, the one Android output that this GStreamer series has. The
//!   system routes it; no device can be chosen.
//! - **The microphone** is not here yet; the engine goes on without.

use std::path::PathBuf;
use std::sync::{LazyLock, MutexGuard, PoisonError};

use super::*;

use crate::capability::{
    AndroidCannot, AndroidCodecClaim, AndroidDecode, AndroidDecoderInfo, AndroidDecoders,
    AndroidWay, ANDROID_CHOICE_LIMIT,
};
use crate::delay_budget::AudioDepths;
use crate::media_android::access_unit::{Stamp, StreamFormat, UnitCodec};
use crate::media_android::decode_loop::{Dropped, LeftBehind};
use crate::media_android::decoder::{self, CodecThread, Decoder, Host, Tell};
use crate::media_candidate::{AndroidSurfaceTarget, Lease};

mod books;
mod branch;
mod codec;

pub(super) use branch::attach_video_branch;

// --- start-up ------------------------------------------------------------------------------------

/// What the shell knows and the engine needs.
pub struct Setup {
    /// `Context.getFilesDir()`.
    pub files: PathBuf,
    /// `Context.getCacheDir()`.
    pub cache: PathBuf,
    /// Reads `MediaCodecList`, which is Java's. Called on any thread but the UI thread.
    pub decoders: fn() -> Vec<AndroidDecoderInfo>,
    /// Software decoders count: an emulator, in a debug build.
    pub software_allowed: bool,
}

static SETUP: OnceLock<Setup> = OnceLock::new();

/// Get the engine ready to start in this process. Starts nothing. Once, and as early as the shell
/// can: it sets environment variables, and the C library does not protect a thread that reads them
/// meanwhile.
pub fn prepare(setup: Setup) {
    let _ = SETUP.set(setup);
    prepare_runtime_environment();
}

/// GLib and GStreamer look for directories in the environment, where Android puts none. The plugins
/// are all in one library, so there is nothing for a registry to remember.
pub(crate) fn configure_plugin_environment() {
    let Some(setup) = SETUP.get() else {
        crate::log_line!(
            "photon-gstreamer: WARNING: the shell named no directories; GStreamer starts without"
        );
        return;
    };
    std::env::set_var("HOME", &setup.files);
    std::env::set_var("TMPDIR", &setup.cache);
    std::env::set_var("XDG_CACHE_HOME", &setup.cache);
    std::env::set_var("GST_REGISTRY_DISABLE", "yes");
}

/// Element factories every session needs. H.264 is the protocol's floor; H.265's are in
/// [`H265_ELEMENTS`]. No decoder and no video sink: neither is an element here.
pub(crate) const REQUIRED_ELEMENTS: &[&str] = &[
    "webrtcbin",
    "nicesrc",
    "nicesink",
    "dtlssrtpdec",
    "srtpdec",
    "sctpdec",
    "rtpbin",
    "rtpulpfecdec",
    "rtph264depay",
    "h264parse",
    "rtpopusdepay",
    "opusdec",
    "audioconvert",
    "audioresample",
    "appsink",
];

const H265_ELEMENTS: [&str; 2] = ["rtph265depay", "h265parse"];

fn missing_h265_elements() -> Vec<&'static str> {
    H265_ELEMENTS
        .into_iter()
        .filter(|element| gst::ElementFactory::find(element).is_none())
        .collect()
}

/// Counterpart: `linux::unsupported_codec_report`.
pub(crate) fn unsupported_codec_report() -> Vec<(VideoCodec, Vec<&'static str>)> {
    let missing = missing_h265_elements();
    if missing.is_empty() {
        Vec::new()
    } else {
        vec![(VideoCodec::H265, missing)]
    }
}

/// Counterpart: `linux::runtime_summary`.
pub(crate) fn runtime_summary() -> String {
    let audio = match gst::ElementFactory::find(AUDIO_SINK) {
        Some(_) => AUDIO_SINK,
        None => "none",
    };
    format!("decoder=mediacodec present=surfaceview audio=opus/{audio}")
}

/// Counterpart: `linux::observed_dependency_revision`.
pub(crate) fn observed_dependency_revision() -> String {
    let mut parts = vec![gst::version_string().to_string()];
    for element in ["webrtcbin", "nicesrc"] {
        if let Some(plugin) =
            gst::ElementFactory::find(element).and_then(|factory| factory.plugin())
        {
            parts.push(format!("{}-{}", plugin.plugin_name(), plugin.version()));
        }
    }
    parts.join("+")
}

/// Counterpart: `linux::observed_presentation_path`. Read before the decoders are chosen and before the
/// stream's codec is known, so it names no decoder; the log does, when one is opened.
pub(crate) fn observed_presentation_path(surface: NativeSurfaceKind) -> String {
    match surface {
        NativeSurfaceKind::AndroidSurface => {
            "MediaCodec, by the stream's codec -> ANativeWindow (SurfaceView)".to_owned()
        }
        NativeSurfaceKind::Headless => "no surface: nothing is decoded".to_owned(),
        other => format!("MediaCodec -> unsupported surface {other:?}"),
    }
}

/// Counterpart: `linux::scanout_series_source`. Nothing records that series here, so there is no
/// latency from the host's capture to the display either; Android 13's frame-rendered callback could
/// give both.
pub(crate) fn scanout_series_source() -> &'static str {
    "none: Android tells when a frame was shown from version 13 on, and that is not read"
}

/// Counterpart: `linux::zero_copy_path`.
pub(crate) fn zero_copy_path() -> &'static str {
    "MediaCodec -> its output surface"
}

// --- which decoder -------------------------------------------------------------------------------

/// What this process knows of the device's decoders. Never held while a decoder is asked, so
/// [`claim`] does not wait for a proof.
static DECODERS: LazyLock<Mutex<AndroidDecoders>> = LazyLock::new(Mutex::default);

/// Held while decoders are asked: one proof at a time in a process. The time spent waiting for it is
/// part of `CHOICE_LIMIT`, so two callers do not take twice as long.
static PROVING: Mutex<()> = Mutex::new(());

fn decoders() -> MutexGuard<'static, AndroidDecoders> {
    DECODERS.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The decoders this device has, chosen and proved. Asks what is open: at first everything, and later
/// what had no answer in time, or a decoder that failed in a session
/// ([`AndroidDecoders`] has the rules). That decodes fixtures and may take
/// `capability::android::CHOICE_LIMIT`, so it is for a worker thread: for the capability report, and
/// for [`start_session`]. Not when a session fails: a phone may have one hardware decoder at a time, and
/// between two sessions nobody has it. Starts GStreamer, as the report does on every platform: without
/// it nothing is claimed, and a codec that this build has no elements for is not asked about.
pub fn decode_support() -> AndroidDecode {
    if let Err(error) = initialize_gstreamer() {
        crate::log_line!("photon-mediacodec: nothing is decoded without the engine: {error}");
        return AndroidDecode::default();
    }
    let from = Instant::now();
    let _one = PROVING.lock().unwrap_or_else(PoisonError::into_inner);
    let question = decoders().question();
    if let (Some(question), Some(setup)) = (question, SETUP.get()) {
        let limit = ANDROID_CHOICE_LIMIT.saturating_sub(from.elapsed());
        let choice = match codec::within(limit, setup.decoders) {
            Ok(mut listed) => {
                if !missing_h265_elements().is_empty() {
                    listed.retain(|decoder| !decoder.mime.eq_ignore_ascii_case("video/hevc"));
                }
                let count = listed.len();
                crate::log_line!(
                    "photon-mediacodec: {count} decoders listed; asking: {question:?}"
                );
                question.ask(
                    &listed,
                    setup.software_allowed,
                    from,
                    Instant::now,
                    codec::prove,
                )
            }
            Err(waited) => question.unread(waited),
        };
        let took = from.elapsed().as_millis();
        crate::log_line!("photon-mediacodec: after {took} ms: {choice:?}");
        decoders().learn(choice);
    }
    let kept = decoders().kept().clone();
    kept
}

/// [`decode_support`] for a look between two sessions: it asks only when it is time to
/// ([`AndroidDecoders::ask_again`]), and says what is known at once otherwise.
pub fn decode_support_again() -> AndroidDecode {
    let on_screen = AndroidSurfaceTarget::window_on_screen();
    let ask = decoders().ask_again(Instant::now(), on_screen);
    if ask {
        return decode_support();
    }
    let kept = decoders().kept().clone();
    kept
}

/// A decoder that was proved failed in a session: the next one asks again, with this way of opening it
/// last.
fn failed_on_surface(way: AndroidWay) {
    crate::log_line!("photon-mediacodec: {way:?} is tried last from now on");
    decoders().mark(way);
}

fn unit_codec(codec: VideoCodec) -> Option<UnitCodec> {
    match codec {
        VideoCodec::H264 => Some(UnitCodec::H264),
        VideoCodec::H265 => Some(UnitCodec::H265),
        VideoCodec::Av1 => None,
    }
}

/// The decoder proved for `codec`. Asks none, and does not wait for a proof under way: the pipeline's
/// streaming thread and the codec thread call it. [`start_session`] has seen to it that there is one.
fn claim(codec: UnitCodec) -> Option<AndroidCodecClaim> {
    let decoders = decoders();
    let kept = decoders.kept();
    match codec {
        UnitCodec::H264 => kept.h264.clone(),
        UnitCodec::H265 => kept.hevc.clone(),
    }
}

/// The end of a session whose stream cannot be decoded here, if it cannot. Counterpart:
/// `linux::decode_unsupported`; here a decoder that is only missing now is a failure of its own kind,
/// which the person may try again ([`AndroidDecoders::cannot`]).
fn cannot_decode(codec: VideoCodec) -> Option<FatalReason> {
    let hevc = unit_codec(codec).map(|codec| codec == UnitCodec::H265);
    let parts = hevc != Some(true) || missing_h265_elements().is_empty();
    let label = codec.label();
    let cannot = decoders().cannot(hevc, parts)?;
    Some(match cannot {
        AndroidCannot::Build(why) => FatalReason::DecodeUnsupported {
            codec: label.to_ascii_lowercase(),
            reason: format!("{label} {why}"),
        },
        AndroidCannot::Device(why) => video_ended(format!("{label}: {why}"), true),
    })
}

/// Counterpart: `linux::parser_output_caps`. `AMediaCodec` takes Annex B, one picture a buffer.
pub(crate) fn parser_output_caps(codec: VideoCodec) -> Option<gst::Caps> {
    let name = match codec {
        VideoCodec::H264 => "video/x-h264",
        VideoCodec::H265 => "video/x-h265",
        VideoCodec::Av1 => return None,
    };
    let caps = gst::Caps::builder(name)
        .field("stream-format", "byte-stream")
        .field("alignment", "au");
    Some(caps.build())
}

/// Counterpart: `linux::video_decoder_name`: the name Android lists it by.
pub(crate) fn video_decoder_name(codec: VideoCodec) -> &'static str {
    static NAMES: Mutex<Vec<&'static str>> = Mutex::new(Vec::new());
    let Some(claim) = unit_codec(codec).and_then(claim) else {
        return "none";
    };
    let mut names = NAMES.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(name) = names.iter().find(|name| **name == claim.decoder) {
        return name;
    }
    // A handful in a process: one for each decoder ever chosen.
    let name: &'static str = Box::leak(claim.decoder.into_boxed_str());
    names.push(name);
    name
}

/// Counterpart: `linux::video_decoder_is_hardware`; here it may be software, in a debug build on an
/// emulator. The engine asks once for each video branch, for the event that reports the decoder, which
/// nothing else logs: so the answer is logged here.
pub(crate) fn video_decoder_is_hardware(codec: VideoCodec) -> bool {
    let hardware = unit_codec(codec)
        .and_then(claim)
        .is_some_and(|claim| claim.hardware);
    crate::log_line!(
        "photon-mediacodec: the engine reports the video decoder {}, hardware: {hardware}",
        video_decoder_name(codec),
    );
    hardware
}

// --- the present path ----------------------------------------------------------------------------

/// Where a session's video goes.
pub trait PresentSink: Send {
    /// `None`: nowhere, and nothing is decoded.
    fn android_target(&self) -> Option<Arc<AndroidSurfaceTarget>>;
}

/// The shell's video surface, or none (`Headless`, for the harness).
pub struct SurfaceSink(pub Option<Arc<AndroidSurfaceTarget>>);

impl PresentSink for SurfaceSink {
    fn android_target(&self) -> Option<Arc<AndroidSurfaceTarget>> {
        self.0.clone()
    }
}

/// What the streaming thread, the codec thread and the engine share.
struct TailShared {
    decoder: Decoder,
    /// How the codec in use, or the last one, was opened. `None`: there was no decoder to open.
    way: Mutex<Option<AndroidWay>>,
    /// Of the codec thread alone.
    books: Mutex<books::FrameBooks>,
    /// Where a keyframe request leaves from, once the branch is there. Weak: the pad's own probes
    /// and callbacks hold this struct.
    keyframe_pad: OnceLock<gst::glib::WeakRef<gst::Pad>>,
    /// The codec, and H.264's profile, once a unit has come.
    stream: OnceLock<(VideoCodec, Option<String>)>,
    latency: Arc<Mutex<LatencyInstrument>>,
    first_frame: Arc<AtomicBool>,
    observer: Arc<dyn SessionObserver>,
    telemetry: Option<CandidateTelemetry>,
    recovery: RecoveryState,
    present_health: PresentHealth,
    fatal_tx: mpsc::UnboundedSender<FatalReason>,
}

/// The codecs of this process that hang.
static LEFT: Mutex<LeftBehind> = Mutex::new(LeftBehind::none());

impl TailShared {
    fn books(&self) -> MutexGuard<'_, books::FrameBooks> {
        self.books.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn way(&self) -> MutexGuard<'_, Option<AndroidWay>> {
        self.way.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Host for TailShared {
    type Codec = codec::Codec;

    fn decoder(&self) -> &Decoder {
        &self.decoder
    }

    fn open(
        &self,
        format: &StreamFormat,
        lease: &Lease,
        tell: Tell,
    ) -> Result<codec::Codec, String> {
        let claim = claim(format.codec);
        let way = claim.map(|claim| (claim.decoder, claim.low_latency));
        crate::log_line!("photon-mediacodec: opening {way:?}");
        // Before the calls that may hang.
        self.way().clone_from(&way);
        let (name, low_latency) = way.ok_or("there is no decoder for this stream")?;
        codec::Codec::open((&name, low_latency), format, Some(lease), tell)
            .map_err(codec::OpenError::into_words)
    }

    fn recovering(&self) -> bool {
        self.recovery.active.load(Ordering::Relaxed)
            || !self.recovery.signaling_available.load(Ordering::Relaxed)
    }

    fn request_keyframe(&self) {
        self.send_keyframe_request();
    }

    fn blame(&self) {
        let way = self.way().clone();
        if let Some(way) = way {
            failed_on_surface(way);
        }
    }

    fn fail(&self, words: String, this_device: bool) {
        let _ = self.fatal_tx.send(video_ended(words, this_device));
    }

    fn decoded(&self, stamp: Option<Stamp>, now: Instant) {
        self.books().decoded(self, stamp, now);
    }

    fn shown(&self, decoded_at: Instant, size: Option<(u32, u32)>) {
        self.books().shown(self, decoded_at, size);
    }

    fn interrupted(&self) {
        self.books().interrupted();
    }

    fn dropped(&self, dropped: Dropped) {
        self.books().dropped(self, dropped);
    }
}

/// The engine's handle on the decoder. Frames are shown as they come out, and SurfaceFlinger paces
/// the display, so there is nothing to pace.
#[derive(Clone, Default)]
pub(crate) struct PresentPacer {
    shared: Option<Arc<TailShared>>,
    /// Ends with the last handle, if nobody stopped it.
    thread: Option<Arc<CodecThread<TailShared>>>,
}

impl PresentPacer {
    pub(crate) fn set_paced(&self, enabled: bool) {
        crate::log_line!(
            "photon-gstreamer: present pacing request ({enabled}) ignored: SurfaceFlinger paces the \
             display"
        );
    }

    pub(crate) fn tick(&self) {}

    /// The system scales the picture to the view, which the shell places.
    pub(crate) fn reconfigure_surface(&self, width_px: u32, height_px: u32, generation: u64) {
        crate::log_line!(
            "photon-gstreamer: surface generation {generation}: {width_px}x{height_px}; the view is \
             the shell's to place"
        );
    }

    /// The engine's tick, each second: whether the decoder hangs. Never waits for it.
    pub(super) fn watch(&self) {
        if let Some(shared) = &self.shared {
            decoder::watch(&**shared);
        }
    }

    /// The session ends: tell the codec thread, and wait for nothing. [`Self::stop`] waits, and what
    /// passes until then is part of its time.
    pub(super) fn begin_stop(&self) {
        if let Some(shared) = &self.shared {
            shared.decoder.begin_stop();
        }
    }

    /// End the codec thread, which lets go of the codec and the surface. Waits for that, for a
    /// limited time ([`decoder::STOP_WAIT`]).
    pub(crate) fn stop(&self) {
        if let Some(thread) = &self.thread {
            thread.stop();
        }
    }
}

/// Why a session whose video could not be shown ends, in these words. The one place that says which kind
/// of failure that is: `this_device`'s, for which the person is told that its decoder failed, or one that
/// may be the connection's ([`Outcome::is_this_device`]).
///
/// [`Outcome::is_this_device`]: crate::media_android::decode_loop::Outcome::is_this_device
fn video_ended(words: String, this_device: bool) -> FatalReason {
    if this_device {
        FatalReason::DecoderFailed(words)
    } else {
        FatalReason::Pipeline(words)
    }
}

/// Counterpart: `linux::PresentPathArgs`.
pub(crate) struct PresentPathArgs<S> {
    pub(crate) sink: S,
    pub(crate) latency: Arc<Mutex<LatencyInstrument>>,
    pub(crate) first_frame: Arc<AtomicBool>,
    pub(crate) observer: Arc<dyn SessionObserver>,
    pub(crate) telemetry: Option<CandidateTelemetry>,
    pub(crate) fatal_tx: mpsc::UnboundedSender<FatalReason>,
    pub(crate) recovery: RecoveryState,
    pub(crate) present_health: PresentHealth,
}

/// Counterpart: `linux::PresentPath`.
pub(crate) struct PresentPath {
    pub(crate) pacer: PresentPacer,
    pub(crate) native_surface_supported: bool,
    /// Always `None`: the pipeline would wait for it without a limit. [`PresentPacer::stop`] waits.
    pub(crate) worker: Option<std::thread::JoinHandle<()>>,
}

/// Start the codec thread. It waits for a surface and for the first keyframe.
pub(crate) fn spawn_present_path<S>(args: PresentPathArgs<S>) -> anyhow::Result<PresentPath>
where
    S: PresentSink + 'static,
{
    let PresentPathArgs {
        sink,
        latency,
        first_frame,
        observer,
        telemetry,
        fatal_tx,
        recovery,
        present_health,
    } = args;
    let decoder = match Decoder::new(sink.android_target(), &LEFT) {
        Ok(decoder) => decoder,
        // Codecs of earlier sessions hang. The engine reads this first of all, and ends with it.
        Err(refusal) => {
            let _ = fatal_tx.send(video_ended(refusal.to_string(), true));
            return Ok(PresentPath {
                pacer: PresentPacer::default(),
                native_surface_supported: true,
                worker: None,
            });
        }
    };
    let shared = Arc::new(TailShared {
        decoder,
        way: Mutex::new(None),
        books: Mutex::default(),
        keyframe_pad: OnceLock::new(),
        stream: OnceLock::new(),
        latency,
        first_frame,
        observer,
        telemetry,
        recovery,
        present_health,
        fatal_tx,
    });
    let thread = CodecThread::start(&shared)?;
    Ok(PresentPath {
        pacer: PresentPacer {
            shared: Some(shared),
            thread: Some(Arc::new(thread)),
        },
        native_surface_supported: true,
        worker: None,
    })
}

/// The target a surface names.
fn resolve(
    surface: &crate::media_candidate::NativeSurface,
) -> Result<Option<Arc<AndroidSurfaceTarget>>, CandidateFailure> {
    match surface.kind {
        NativeSurfaceKind::AndroidSurface => AndroidSurfaceTarget::resolve(surface.handle)
            .map(Some)
            .ok_or_else(|| {
                CandidateFailure::Contract("the video surface's target is gone".to_owned())
            }),
        NativeSurfaceKind::Headless => Ok(None),
        other => Err(CandidateFailure::Contract(format!(
            "the Android GStreamer engine cannot attach a {other:?} surface"
        ))),
    }
}

/// Attach the engine to the shell's video surface. `Headless` runs a whole session and decodes
/// nothing.
pub(crate) fn start_session(
    connect_url: String,
    surface: crate::media_candidate::NativeSurface,
    observer: Arc<dyn SessionObserver>,
    telemetry: CandidateTelemetry,
    config: crate::media_candidate::CandidateConfig,
    reattach: bool,
    terms: super::SessionTerms,
) -> Result<InteractiveSession, CandidateFailure> {
    let target = resolve(&surface)?;
    // Usually done for the report, long ago. Here, on the player's worker, and not when the video
    // comes, on the pipeline's thread.
    decode_support();
    InteractiveSession::start_instrumented(
        connect_url,
        SurfaceSink(target),
        observer,
        Some(telemetry),
        config,
        reattach,
        terms,
    )
    .map_err(|error| CandidateFailure::Media(error.to_string()))
}

/// Show the running session on another target: the codec thread lets go of the old one's surface,
/// takes the new one's, and asks for a keyframe.
pub(crate) fn rebind_presentation_surface(
    pacer: &PresentPacer,
    surface: &crate::media_candidate::NativeSurface,
) -> Result<(), CandidateFailure> {
    let (Some(shared), Some(target)) = (&pacer.shared, resolve(surface)?) else {
        return Err(CandidateFailure::Contract(
            "there is no video surface to change to".to_owned(),
        ));
    };
    shared.decoder.set_target(target);
    Ok(())
}

// --- audio ---------------------------------------------------------------------------------------

/// Counterpart: `linux::AUDIO_SINK_LABEL`.
pub(crate) const AUDIO_SINK_LABEL: &str = "OpenSL ES";

const AUDIO_SINK: &str = "openslessink";

/// Counterpart: `linux::build_audio_sink`. A `GstAudioBaseSink`, so it takes both of the delay
/// budget's ring terms. One segment of the ring at a time waits inside OpenSL ES: the sink hands over one
/// at the start, and the next when that one is done (`_opensles_player_cb`), though its queue has room
/// for half of the ring's: three at 60 ms of ring in segments of 10 ms. What the system adds after that is in no figure of ours.
///
/// `provide-clock=false` for the reason given on every platform: both pipelines have one shared clock,
/// and a clock that is offered and goes with its sink posts `CLOCK_LOST`.
pub(crate) fn build_audio_sink(
    device_uid: Option<&str>,
    depths: &AudioDepths,
) -> anyhow::Result<gst::Element> {
    if device_uid.is_some() {
        crate::log_line!("photon-gstreamer: the system routes the sound; no output can be chosen");
    }
    Ok(gst::ElementFactory::make(AUDIO_SINK)
        .name("audio-sink")
        .property("sync", depths.sink_sync)
        .property("provide-clock", false)
        .property("buffer-time", depths.sink_buffer_time_us as i64)
        .property("latency-time", depths.sink_latency_time_us as i64)
        // What the volume keys and the "Media" volume are for.
        .property_from_str("stream-type", "media")
        .build()?)
}

/// Counterpart: `linux::build_microphone_source`. Not yet: the engine reports a microphone that is
/// not available.
pub(crate) fn build_microphone_source() -> anyhow::Result<gst::Element> {
    Err(anyhow::anyhow!(
        "the microphone is not available on Android yet"
    ))
}

/// Counterpart: `linux::set_microphone_device`. There is no source to set it on.
pub(crate) fn set_microphone_device(_source: &gst::Element, _device_id: &str) {}

/// Counterpart: `linux::audio_device_class`.
pub(crate) fn audio_device_class(direction: AudioDirection) -> &'static str {
    match direction {
        AudioDirection::Output => "Audio/Sink",
        AudioDirection::Input => "Audio/Source",
    }
}

/// Counterpart: `linux::audio_device_uid`. No plugin here lists devices, and the system routes.
pub(crate) fn audio_device_uid(_properties: &gst::Structure) -> Option<String> {
    None
}
