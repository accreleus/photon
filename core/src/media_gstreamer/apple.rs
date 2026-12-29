//! Apple platform adapter for the shared GStreamer media engine.
//!
//! Everything here is a thing macOS answers differently from Linux: which decoder factory the
//! video branch instantiates, what a decoded frame *is* on the way to the screen, which audio
//! elements bracket the Opus path, and how a packaged build finds its plugins. The engine in
//! [`super`] owns the parts that are the same on every platform — signaling, the playout
//! controller, NACK/FEC transceiver configuration, the audio and microphone branch shapes, the
//! recovery ladder, and the stats poll.
//!
//! The seam is deliberately narrow, and every item below is named in [`super::platform`].

#[cfg(target_os = "macos")]
use std::path::PathBuf;
use std::sync::Condvar;

use gst_video::prelude::*;

use crate::media_shared::metal_render::CaMetalLayerSink;
use crate::media_shared::present::{
    ColorMatrix, ColorRange, ColorTransfer, CvPixelBufferFrame, FrameColorimetry, FramePixels,
    FrameSurface, FrameTimings, NullMetalSink, PresentFrame, PresentedObserver, PresentedSample,
};

use super::present_schedule::{PresentSchedule, ScheduleStep};
use super::*;

use crate::delay_budget::AudioDepths;

/// The presentation surface the engine hands decoded frames to on this platform.
///
/// On Apple that is the shared Metal adapter's sink trait; the Linux adapter names its own type
/// under the same alias, so the engine is generic over "the platform's sink" and nothing more.
pub(crate) use crate::media_shared::present::MetalSink as PresentSink;

/// Element factories the packaged Apple runtime must be able to resolve before a session starts.
#[cfg(target_os = "macos")]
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
    "rtph265depay",
    "h265parse",
    "rtpav1depay",
    "av1parse",
    "vtdec_hw",
    "appsink",
    "rtpopusdepay",
    "opusdec",
    "audioconvert",
    "audioresample",
    "osxaudiosink",
];

// The initial tvOS adapter negotiates H.264 only; iOS shares it (the same official static
// XCFramework, the same stock `applemedia`, the same simulator decoder). Optional codec plugins must not
// prevent the supported branch from starting. Simulator permits VideoToolbox software
// decode explicitly; this is development evidence, never hardware certification.
#[cfg(any(target_os = "ios", target_os = "tvos"))]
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
    "vtdec",
    "appsink",
    "rtpopusdepay",
    "opusdec",
    "audioconvert",
    "audioresample",
    "osxaudiosink",
];

/// Official Apple artifacts (iOS and tvOS) statically link plugins; filesystem discovery cannot
/// register them. Called once, after gst::init and before checking factories.
#[cfg(any(target_os = "ios", target_os = "tvos"))]
pub(crate) fn register_static_plugins() {
    macro_rules! register {
        ($($symbol:ident),+ $(,)?) => {{
            extern "C" { $(fn $symbol();)+ }
            // SAFETY: linked GStreamer plugin entry points, after gst_init, once.
            unsafe { $($symbol();)+ }
        }};
    }
    register!(
        gst_plugin_coreelements_register,
        gst_plugin_app_register,
        gst_plugin_audioconvert_register,
        gst_plugin_audioresample_register,
        gst_plugin_playback_register,
        gst_plugin_typefindfunctions_register,
        gst_plugin_videoparsersbad_register,
        gst_plugin_opus_register,
        gst_plugin_osxaudio_register,
        gst_plugin_webrtc_register,
        gst_plugin_nice_register,
        gst_plugin_dtls_register,
        gst_plugin_srtp_register,
        gst_plugin_sctp_register,
        gst_plugin_rtpmanager_register,
        gst_plugin_rtp_register,
    );
    // The framework's stock applemedia holds 16 HEVC frames before its first output. Photon's
    // patched build (scripts/build/build-gstreamer-patched-tvos.sh) is linked under a renamed entry
    // point, so exactly one of the two is registered and the stock objects are never linked.
    #[cfg(feature = "tvos-patched-applemedia")]
    register!(gst_plugin_photonapplemedia_register);
    #[cfg(not(feature = "tvos-patched-applemedia"))]
    register!(gst_plugin_applemedia_register);
}

/// The decode/present/audio summary the engine prints once at startup.
pub(crate) fn runtime_summary() -> String {
    // Always printed, unlike the AV1 probe's QUASAR_MEDIA_DEBUG line: on tvOS this is how a log
    // says which applemedia the app linked, and the HEVC first-frame hold depends on it.
    format!("appsink_buffers=1 appsink_drop=true appsink_sync=false decoder={} present=Metal audio=opus/osxaudiosink simulator={} applemedia={}", video_decoder_name(VideoCodec::H264), cfg!(target_env = "sim"), if loaded_applemedia_is_patched() { "photon-patched" } else { "stock" })
}

/// The stable identifier a device is selected by later.
///
/// The CoreAudio **UID** rather than the numeric `AudioDeviceID`: the numeric id is reassigned
/// across reboots and re-plugs, so a shell that remembered one would silently select a different
/// device. `osxaudiosink`/`osxaudiosrc` accept the UID directly through `unique-id`, so the id a
/// picker shows and the id the element takes cannot drift apart.
pub(crate) fn audio_device_uid(properties: &gst::Structure) -> Option<String> {
    properties.get::<String>("unique-id").ok()
}

/// Optional codecs this build cannot carry, with the elements they are missing.
///
/// Always empty here. [`REQUIRED_ELEMENTS`] above already lists every codec's depayloader and
/// parser, and the staged GStreamer bundle a packaged Apple build ships is built to contain them,
/// so "the element is missing" is an init failure on this platform rather than a capability
/// question. Linux cannot make that assumption — several distributions do not package
/// `gst-plugins-rs` at all — so the seam exists for its benefit and this side answers "nothing
/// missing" rather than being refactored to a shape it does not need.
pub(crate) fn unsupported_codec_report() -> Vec<(VideoCodec, Vec<&'static str>)> {
    Vec::new()
}

/// Human-readable name of the presentation tail, for the branch-attached log line.
pub(crate) const PRESENT_TAIL_LABEL: &str = "Metal";

/// [`PRESENT_TAIL_LABEL`], as the engine asks every platform for it (Linux's depends on the
/// session's tail).
pub(crate) fn present_tail_label() -> &'static str {
    PRESENT_TAIL_LABEL
}

/// How often the present worker emits its `photon-present:` diagnostic line, and the timeout the
/// worker's otherwise-indefinite mailbox wait is bounded by so the line still appears once a
/// second even on a session presenting nothing at all (a present worker that has actually stalled
/// then shows up as this line *stopping*, not as silence indistinguishable from "nothing to do").
const PRESENT_DIAGNOSTIC_INTERVAL: Duration = Duration::from_secs(1);

/// Counters accumulated by the present worker between two `photon-present:` diagnostic lines.
/// Reset to default every time a line is emitted.
#[derive(Default)]
struct PresentWorkerDiagnostics {
    /// Frames handed to the worker by the decode side (pacer `push`) and taken off the mailbox
    /// this window, whether or not they were actually presented.
    frames_received: u64,
    /// Frames this window that reached `sink.upload()` and were not skipped/dropped/errored.
    frames_presented: u64,
    /// Frames dropped by the staleness gate (MED-16) this window.
    frames_dropped_stale: u64,
    /// Paced ticks this window that found no frame queued (`WorkerStep::IdleTick`) — a tick the
    /// display asked for that decode had nothing ready for.
    missed_ticks: u64,
    /// The slowest single `sink.upload()` call this window, in milliseconds — the present
    /// worker's own stall time, independent of whether anything downstream is backed up on it
    /// (the decode/appsink side hands off through the latest-wins mailbox and does not block on
    /// this thread, so a slow upload here does not by itself explain a decode-side stall, but a
    /// consistently large value here means the present thread itself is the one falling behind).
    max_present_ms: f64,
    /// Whether the pacer was in paced mode as of the last mailbox read this window.
    pacing_paced: bool,
}

/// Prove that the packaged runtime can discover and construct every negotiated media branch.
///
/// This is deliberately invoked from the Photon executable rather than a Cargo test: a test
/// process is linked to Homebrew's GStreamer and cannot safely load plugins whose dependencies
/// have been rewritten to the copy bundled inside Photon.app.
pub(crate) fn runtime_probe() -> anyhow::Result<String> {
    initialize_gstreamer()?;

    let codecs = if cfg!(any(target_os = "ios", target_os = "tvos")) {
        &[VideoCodec::H264][..]
    } else {
        &[VideoCodec::H264, VideoCodec::H265, VideoCodec::Av1][..]
    };
    for &codec in codecs {
        let pipeline = gst::Pipeline::new();
        let source = gst::Pad::builder(gst::PadDirection::Src).build();
        let present_pacer = PresentPacer::default();
        let (fatal_tx, _fatal_rx) = mpsc::unbounded_channel();
        attach_video_branch(
            &pipeline,
            &source,
            codec,
            present_pacer,
            VideoBranchInstrumentation {
                latency: Arc::new(Mutex::new(LatencyInstrument::new())),
                cpu_maps: Arc::new(AtomicU64::new(0)),
                telemetry: None,
                native_surface_supported: true,
                abs_capture_time_ext_id: Arc::new(AtomicU32::new(ABS_CAPTURE_TIME_EXT_ABSENT)),
            },
            fatal_tx,
        )?;
    }

    let pipeline = gst::Pipeline::new();
    let source = gst::Pad::builder(gst::PadDirection::Src).build();
    attach_audio_branch(&pipeline, &source, &AudioProbe::default())?;

    Ok(format!(
        "{} (libnice {}): {} video, Opus audio, and the {} presentation tail are ready",
        gst::version_string(),
        super::libnice_label(),
        codecs
            .iter()
            .map(|codec| codec.label())
            .collect::<Vec<_>>()
            .join(", "),
        platform::PRESENT_TAIL_LABEL,
    ))
}

pub(crate) fn decoded_video_info(sample: &gst::Sample) -> anyhow::Result<gst_video::VideoInfo> {
    let caps = sample
        .caps()
        .ok_or_else(|| anyhow::anyhow!("decoded sample has no caps"))?;
    Ok(gst_video::VideoInfo::from_caps(caps)?)
}

/// An overridable caps field value, for the AV1 negotiation experiment.
fn env_choice(variable: &str, default: &'static str) -> String {
    match std::env::var(variable) {
        Ok(value) if !value.trim().is_empty() => {
            let value = value.trim().to_owned();
            crate::log_line!(
                "photon-gstreamer: {variable} overrides the default caps value to {value}"
            );
            value
        }
        _ => default.to_owned(),
    }
}

/// Whether this machine can actually decode AV1: hardware support **and** a decoder that will
/// not crash on a stream with no `codec_data`.
///
/// Both halves are load-bearing and neither implies the other. An M3-or-later Mac reports AV1
/// hardware decode, and a stock `vtdec_hw` still dies on the first frame of a WebRTC AV1 stream
/// because it has no configuration record to build a `CMFormatDescription` from. Advertising AV1
/// in the capability report is what makes the host offer the rung, so this is the gate between
/// the fleet and that crash.
#[cfg(target_os = "macos")]
pub(crate) fn av1_decode_available() -> bool {
    hardware_decode_supported(*b"av01") && patched_applemedia_available()
}

/// The marker `third_party/patches/gst-plugins-bad/0003-…` puts in `vtdec_hw`'s description.
pub(crate) const PATCHED_APPLEMEDIA_MARKER: &str = "photon-patched: av1C synthesis";

/// The factory-metadata half of [`patched_applemedia_available`]: needs the plugin registered but
/// not [`initialize_gstreamer`], so it is safe to call from inside it.
fn loaded_applemedia_is_patched() -> bool {
    // Both decoders carry the marker; the simulator has no vtdec_hw, so fall back to vtdec.
    gst::ElementFactory::find("vtdec_hw")
        .or_else(|| gst::ElementFactory::find("vtdec"))
        .and_then(|factory| {
            factory
                .metadata(gst::ELEMENT_METADATA_DESCRIPTION)
                .map(|description| description.contains(PATCHED_APPLEMEDIA_MARKER))
        })
        .unwrap_or(false)
}

/// Whether the loaded `applemedia` plugin is Photon's patched build.
///
/// Asked of the element factory's metadata rather than inferred from a path or an environment
/// variable, because the question is "what will this decoder do with a stream that has no
/// `codec_data`", and only the loaded binary can answer it. A stock plugin — Homebrew's, a
/// system one, a future bottle that silently replaces ours — simply lacks the string.
///
/// Cached: it cannot change without reloading the registry, and it is asked once per attach.
pub(crate) fn patched_applemedia_available() -> bool {
    static PATCHED: OnceLock<bool> = OnceLock::new();
    *PATCHED.get_or_init(|| {
        // The factory lookup needs a registry, and this can be the first thing a process asks —
        // the capability report is built before any session exists.
        if initialize_gstreamer().is_err() {
            return false;
        }
        let patched = loaded_applemedia_is_patched();
        if std::env::var_os("QUASAR_MEDIA_DEBUG").is_some() {
            crate::log_line!(
                "photon-gstreamer: applemedia plugin is {}",
                if patched {
                    "Photon's patched build (AV1 av1C synthesis available)"
                } else {
                    "stock (AV1 refused: vtdec_hw crashes without codec_data)"
                }
            );
        }
        patched
    })
}

/// Whether HEVC decodes without the stock plugin's reorder hold, so it can be advertised.
///
/// A stock `vtdec_hw` sizes the HEVC reorder queue from the largest level rather than the
/// stream's SPS and holds 16 frames before emitting the first (patch 0001): 267 ms at 60 fps,
/// 133 ms at 120. Nothing downstream can win that back, so a client with the stock plugin reports
/// no HEVC and the host sends H.264, whose SPS the stock plugin already reads. On tvOS this is the
/// fallback for a build that linked the official framework's stock plugin (the patched build
/// failed, or `--stock-applemedia`); the H.264 floor in the capability report keeps that report
/// launchable. On macOS it gates the report's HEVC the same way (#116). `PHOTON_ALLOW_STOCK_HEVC=1`
/// advertises it anyway, for A/B comparison, in a debug build only
/// ([`crate::capability::hevc_advertised`]).
pub(crate) fn hevc_low_latency_available() -> bool {
    let patched = patched_applemedia_available();
    let stock_override = std::env::var_os("PHOTON_ALLOW_STOCK_HEVC").is_some();
    let release = !cfg!(debug_assertions);
    if stock_override && release && !patched {
        static IGNORED: std::sync::Once = std::sync::Once::new();
        IGNORED.call_once(|| {
            crate::log_line!(
                "photon-gstreamer: PHOTON_ALLOW_STOCK_HEVC ignored: a release build never \
                 advertises HEVC on the stock applemedia plugin (#116)"
            );
        });
    }
    crate::capability::hevc_advertised(patched, stock_override, release)
}

/// Whether AV1 caps carry the `av1C` configuration record VideoToolbox needs.
///
/// Split out from the probe so the predicate is testable without a live pipeline: the interesting
/// input is caps that look complete — resolution, profile, level, bit depth all present — and are
/// missing only this one field, which is exactly what `av1parse` produces.
pub(crate) fn av1_caps_carry_codec_data(caps: &gst::CapsRef) -> bool {
    caps.structure(0)
        .is_some_and(|structure| structure.has_field("codec_data"))
}

/// Refuse an AV1 stream `vtdec_hw` would crash on, instead of letting it crash.
///
/// On 2026-09-03 an AV1 run died with `EXC_BAD_ACCESS` at `0x2` inside
/// `libgstapplemedia.dylib`'s `create_format_description_from_codec_data`, called from
/// `gst_vtdec_handle_frame` — a null dereference on the first frame handed to the decoder, which
/// took the process and leaked the session with it. Every stage before it succeeded: the branch
/// built, caps negotiated, and the depayloader and parser produced buffers.
///
/// `create_format_description_from_codec_data` is named for what it needs. For AV1 that is the
/// `av1C` configuration record, carried in the caps as `codec_data`; VideoToolbox cannot build a
/// `CMFormatDescription` without it. So this checks for the field on the caps that reach the
/// decoder, and if it is missing, drops the caps event and every buffer behind it and reports a
/// decode failure through the usual fatal path.
///
/// It is a guard, not a fix: a crash we can turn into an error is still a stream we cannot play.
/// What it buys is that the failure arrives as a message the session can act on — and that the
/// supervisor is not the only thing standing between a missing field and a leaked rig session.
fn guard_av1_codec_data(
    parser_src: &gst::Pad,
    fatal_tx: &mpsc::UnboundedSender<FatalReason>,
) -> anyhow::Result<()> {
    // The element the refusal is attributed to on the bus. Resolved before the probe so a
    // failure to find it is a build-time error rather than a silent no-op inside a callback.
    let parser = parser_src
        .parent_element()
        .ok_or_else(|| anyhow::anyhow!("the video parser's src pad has no parent element"))?;
    let refused = Arc::new(AtomicBool::new(false));
    let probe_refused = refused.clone();
    let probe_tx = fatal_tx.clone();
    // Weak: the probe is on a pad of this element.
    let probe_parser = parser.downgrade();
    parser_src.add_probe(
        gst::PadProbeType::EVENT_DOWNSTREAM | gst::PadProbeType::BUFFER,
        move |_pad, info| {
            if probe_refused.load(Ordering::SeqCst) {
                // Nothing more reaches the decoder once we have refused: the crash is on the
                // first buffer, so letting any through would defeat the whole exercise.
                return gst::PadProbeReturn::Drop;
            }
            let Some(event) = info.event() else {
                return gst::PadProbeReturn::Ok;
            };
            let gst::EventView::Caps(caps_event) = event.view() else {
                return gst::PadProbeReturn::Ok;
            };
            let caps = caps_event.caps();
            if av1_caps_carry_codec_data(caps) {
                crate::log_line!(
                    "photon-gstreamer: AV1 caps carry codec_data (av1C); decoder engaged"
                );
                return gst::PadProbeReturn::Ok;
            }
            probe_refused.store(true, Ordering::SeqCst);
            let reason = format!(
                "the AV1 stream reached vtdec_hw without a codec_data (av1C) configuration \
                 record, which VideoToolbox needs to build a CMFormatDescription. Handing it \
                 the stream anyway crashes the process inside libgstapplemedia \
                 (create_format_description_from_codec_data, null dereference), so the branch \
                 is refused instead. Negotiated caps: {caps}"
            );
            let _ = probe_tx.send(FatalReason::DecodeUnsupported {
                codec: "av1".into(),
                reason: reason.clone(),
            });
            // Also posted on the bus, so the refusal stops the pipeline the way any other stream
            // error does. Without it the branch merely went quiet: upstream kept depayloading
            // into a pad that dropped everything, and the session sat producing nothing until
            // its timeout instead of ending with a reason.
            if let Some(parser) = probe_parser.upgrade() {
                gst::element_error!(parser, gst::StreamError::Decode, ("{}", reason));
            }
            gst::PadProbeReturn::Drop
        },
    );
    Ok(())
}

/// Caps the parser must produce for `vtdec_hw` to accept the stream.
///
/// `rtpav1depay` emits OBU-aligned buffers and VideoToolbox wants whole temporal units, so AV1
/// needs an explicit realignment the H.26x parsers do their own way.
pub(crate) fn parser_output_caps(codec: VideoCodec) -> Option<gst::Caps> {
    match codec {
        // `stream-format` and `alignment` are overridable because which pair `vtdec_hw` actually
        // accepts is an empirical question, and the way to answer it is to try the alternatives on
        // a rig rather than to argue about the caps documentation. The default is the one
        // VideoToolbox's own caps advertise.
        VideoCodec::Av1 => Some(
            gst::Caps::builder("video/x-av1")
                .field(
                    "stream-format",
                    env_choice("QUASAR_AV1_STREAM_FORMAT", "obu-stream"),
                )
                .field("alignment", env_choice("QUASAR_AV1_ALIGNMENT", "tu"))
                .build(),
        ),
        VideoCodec::H264 | VideoCodec::H265 => None,
    }
}

/// Refuse a stream this platform's decoder would crash on.
///
/// Only AV1 needs it here, and only on Apple: see [`guard_av1_codec_data`].
pub(crate) fn guard_decoder_input(
    codec: VideoCodec,
    parser_src: &gst::Pad,
    fatal_tx: &mpsc::UnboundedSender<FatalReason>,
) -> anyhow::Result<()> {
    // Only AV1, and only on a stock plugin. A patched `vtdec_hw` builds the `av1C` record from the
    // sequence header OBU itself, so guarding there would refuse a stream that decodes perfectly
    // well — which is why the condition is asked of the loaded binary rather than assumed.
    if matches!(codec, VideoCodec::Av1) && !patched_applemedia_available() {
        return guard_av1_codec_data(parser_src, fatal_tx);
    }
    Ok(())
}

/// Where the scanout cadence series is read from, for the playout-health diagnostic.
pub(crate) const SCANOUT_SERIES_SOURCE: &str = "CAMetalDrawable.presentedTime; on-screen cadence";

/// The route a frame takes when it costs no full-frame CPU pass, for the teardown diagnostic.
pub(crate) const ZERO_COPY_PATH: &str = "VideoToolbox IOSurface -> Metal";

/// [`SCANOUT_SERIES_SOURCE`], as the engine asks every platform for it.
pub(crate) fn scanout_series_source() -> &'static str {
    SCANOUT_SERIES_SOURCE
}

/// [`ZERO_COPY_PATH`], as the engine asks every platform for it.
pub(crate) fn zero_copy_path() -> &'static str {
    ZERO_COPY_PATH
}

/// Whether this platform can decode `codec` at all.
///
/// Always `None` on Apple: `vtdec_hw` exists for every codec the engine negotiates, and the cases
/// it cannot actually play are caught later and more precisely — by [`hardware_decode_supported`]
/// for a machine with no engine for the codec, and by [`guard_av1_codec_data`] for a stream
/// missing the `av1C` record.
pub(crate) fn decode_unsupported(_codec: VideoCodec) -> Option<String> {
    #[cfg(any(target_os = "ios", target_os = "tvos"))]
    if matches!(_codec, VideoCodec::Av1) {
        return Some(
            if cfg!(target_os = "tvos") {
                "The tvOS adapter has not validated AV1 decode"
            } else {
                "The iOS adapter has not validated AV1 decode"
            }
            .into(),
        );
    }
    None
}

/// What the audio branch renders to, for the branch-attached log line.
pub(crate) const AUDIO_SINK_LABEL: &str = "CoreAudio";

/// The one hardware decoder Apple offers. `vtdec_hw` is hardware-only by construction — it is the
/// element that refuses to fall back to software — so there is no "did we get hardware?" question
/// to answer at build time, only "does this machine have a decoder at all"
/// ([`hardware_decode_available`]).
pub(crate) fn make_video_decoder(_codec: VideoCodec) -> anyhow::Result<gst::Element> {
    Ok(gst::ElementFactory::make(video_decoder_name(_codec))
        .name("video-decoder")
        .build()?)
}

/// Factory name of the decoder this branch actually instantiated, for logs and evidence.
pub(crate) fn video_decoder_name(_codec: VideoCodec) -> &'static str {
    if cfg!(all(
        any(target_os = "ios", target_os = "tvos"),
        target_env = "sim"
    )) {
        "vtdec"
    } else {
        "vtdec_hw"
    }
}

/// GStreamer device-provider class for one half of the audio path.
pub(crate) fn audio_device_class(direction: AudioDirection) -> &'static str {
    match direction {
        AudioDirection::Output => "Audio/Sink",
        AudioDirection::Input => "Audio/Source",
    }
}

/// The capture element the microphone send branch is built on.
pub(crate) fn build_microphone_source() -> anyhow::Result<gst::Element> {
    Ok(gst::ElementFactory::make("osxaudiosrc")
        .name("microphone-source")
        .build()?)
}

/// Point the microphone source at one capture device.
///
/// `osxaudiosrc` takes either the numeric CoreAudio `AudioDeviceID` or the persistent `unique-id`,
/// and a shell that remembered a numeric id across a re-plug would select the wrong device, so a
/// value that does not parse as a number is treated as a UID.
pub(crate) fn set_microphone_device(source: &gst::Element, device_id: &str) {
    match device_id.parse::<i32>() {
        Ok(numeric) => source.set_property("device", numeric),
        Err(_) => source.set_property("unique-id", device_id),
    }
}

/// Publish Photon's curated plugin bundle to GStreamer's environment.
///
/// # Safety / ordering (MED-13)
///
/// This calls [`std::env::set_var`], which races any concurrent `getenv`. It runs as early as
/// the shell can arrange — [`crate::ffi_media::prepare_media_runtime`] is called at the start of
/// the app's `main`, before AppKit is started, before the tokio runtime exists, and
/// before any Photon thread is spawned. [`initialize_gstreamer`] calls it too, behind the same
/// `OnceLock`, so a test binary or the `--probe-media-runtime` path is never left unconfigured.
///
/// What this does **not** claim is a single-threaded process. By the time `main` runs,
/// the Objective-C runtime, dyld and libdispatch have already brought up threads of their own,
/// and nothing in the app can run before them. The residual window is therefore small and
/// no-Photon-code-wide rather than zero. Removing it entirely means not using `setenv` at all —
/// passing the plugin path to `gst_init` via `GST_PLUGIN_PATH` set by the launcher, or building
/// a registry at package time — which is a packaging change, not a client one.
///
/// A packaged build resolves the scanner **only** inside the bundle: there is no Homebrew
/// fallback once `Contents/PlugIns/gstreamer` exists, so the release claim of "no external
/// runtime search paths" holds. An unpackaged developer build (no bundle) is left entirely
/// alone and uses GStreamer's own defaults.
///
/// The variables are always set, over what the process was started with: a value that a shell
/// exports for another program is not meant for Photon.
#[cfg(any(target_os = "ios", target_os = "tvos"))]
pub(crate) fn configure_plugin_environment() {}

/// Where the bundled libraries look for modules and configuration, below `Contents`.
///
/// Each has a folder of the machine that built it compiled in. OpenSSL reads `openssl.cnf` there at its
/// first use: libnice signs its STUN messages with OpenSSL and ends the process if that fails, which
/// a configuration that switches the algorithms off brings about. libgio has a folder for its modules.
/// The bundle has nothing at these places, which means each library's defaults
/// (`docs/licenses/gstreamer-macos.md`).
///
/// `scripts/release/test_macos_stun_signing.py` and `test_macos_runtime_paths.py` read this table and
/// try it on the libraries of a built app.
#[cfg(target_os = "macos")]
const RUNTIME_PLACES: [(&str, &str); 2] = [
    ("GIO_MODULE_DIR", "PlugIns/gio-modules"),
    ("OPENSSL_CONF", "Resources/openssl.cnf"),
];

/// Variables that add a folder to those of [`RUNTIME_PLACES`]. They are removed.
#[cfg(target_os = "macos")]
const RUNTIME_REMOVED: [&str; 1] = ["GIO_EXTRA_MODULES"];

/// The variables of [`RUNTIME_PLACES`] for the bundle with this `Contents`.
#[cfg(target_os = "macos")]
fn runtime_places(
    contents: &std::path::Path,
) -> impl Iterator<Item = (&'static str, PathBuf)> + '_ {
    RUNTIME_PLACES
        .iter()
        .map(|(variable, place)| (*variable, contents.join(place)))
}

#[cfg(target_os = "macos")]
pub(crate) fn configure_plugin_environment() {
    let Some(path) = std::env::current_exe().ok().and_then(|exe| {
        exe.parent()?
            .parent()?
            .join("PlugIns/gstreamer")
            .canonicalize()
            .ok()
    }) else {
        return;
    };
    std::env::set_var("GST_PLUGIN_SYSTEM_PATH_1_0", "");
    std::env::set_var("GST_PLUGIN_PATH_1_0", &path);
    if let Some(cache) = dirs_cache_path() {
        std::env::set_var("GST_REGISTRY_1_0", cache.join("registry-arm64.bin"));
    }
    let contents = path.parent().and_then(std::path::Path::parent);
    for (variable, place) in contents.into_iter().flat_map(runtime_places) {
        std::env::set_var(variable, &place);
        crate::log_line!("photon-gstreamer: {variable}={}", place.display());
    }
    for variable in RUNTIME_REMOVED {
        if std::env::var_os(variable).is_some() {
            std::env::remove_var(variable);
            crate::log_line!("photon-gstreamer: {variable} removed");
        }
    }
    let scanner = contents
        .map(|contents| contents.join("Helpers/gst-plugin-scanner"))
        .filter(|scanner| scanner.is_file());
    match scanner {
        Some(scanner) => std::env::set_var("GST_PLUGIN_SCANNER_1_0", &scanner),
        None => crate::log_line!(
            "photon-gstreamer: bundled plugin scanner missing under {}; \
             plugin discovery is limited to already-loaded plugins",
            path.display()
        ),
    }
    crate::log_line!("photon-gstreamer: curated plugin path={}", path.display());
}

#[cfg(target_os = "macos")]
fn dirs_cache_path() -> Option<PathBuf> {
    let base = std::env::var_os("HOME").map(PathBuf::from)?;
    let path = base.join("Library/Caches/Photon/GStreamer");
    if std::fs::create_dir_all(&path).is_ok() {
        Some(path)
    } else {
        None
    }
}

/// Accepted decoded formats.
///
/// `NV12` is 8-bit 4:2:0 (VideoToolbox's default for H.264/HEVC Main); `P010_10LE` is the 10-bit
/// equivalent, which HEVC Main10 and any future HDR profile produce. Listing both means a 10-bit
/// stream negotiates instead of failing outright, and the texture format is then chosen per frame
/// from the caps rather than assumed (MED-09).
pub(crate) fn decoded_video_caps() -> gst::Caps {
    gst::Caps::builder_full()
        .structure(
            gst::Structure::builder("video/x-raw")
                .field("format", "NV12")
                .build(),
        )
        .structure(
            gst::Structure::builder("video/x-raw")
                .field("format", "P010_10LE")
                .build(),
        )
        .build()
}

/// Whether this machine can decode H.264 in hardware.
///
/// `vtdec_hw` *exists* on a GitHub-hosted macOS VM — the `applemedia` plugin loads and the element
/// factory resolves — but the VM has no hardware video decoder, so the element negotiates no caps
/// and any pipeline built around it fails to link or produces no buffers. Tests that drive a real
/// decode therefore have to ask about the hardware, not about the element.
///
/// `VTIsHardwareDecodeSupported` is VideoToolbox's own answer to exactly that question (macOS
/// 10.13+), which makes it both cheaper and more truthful than building a probe pipeline and
/// timing it out: it is what the frameworks consult themselves.
///
/// Memoised — the answer cannot change within a process — and the verdict is printed once so a CI
/// log says plainly why a hardware-gated test did or did not run.
///
/// `QUASAR_FORCE_NO_HW_DECODE=1` forces the negative answer. That exists so the skip path can be
/// exercised on a machine that *does* have hardware: a gate nobody can reproduce locally is a gate
/// that quietly rots until CI goes red again.
/// Whether VideoToolbox decodes `codec` in hardware on this machine.
///
/// The generalisation of [`hardware_videotoolbox_available`], which asks about H.264 only. AV1 is
/// the reason it exists: the element and the branch resolve on every Apple Silicon Mac, but only
/// M3-class silicon and later have an AV1 hardware decoder, so "the pipeline built" says nothing
/// about whether a frame can be decoded. `codec` is a `CMVideoCodecType` FourCC — `avc1`, `hvc1`,
/// `av01`.
pub(crate) fn hardware_decode_supported(codec: [u8; 4]) -> bool {
    // `Boolean` is CoreFoundation's `unsigned char`; `CMVideoCodecType` is a `FourCharCode`.
    #[link(name = "VideoToolbox", kind = "framework")]
    extern "C" {
        fn VTIsHardwareDecodeSupported(codec_type: u32) -> u8;
    }
    // SAFETY: a pure query on a framework function with no pointer arguments and no preconditions
    // beyond the codec constant.
    unsafe { VTIsHardwareDecodeSupported(u32::from_be_bytes(codec)) != 0 }
}

pub(crate) fn hardware_decode_available() -> bool {
    static AVAILABLE: OnceLock<bool> = OnceLock::new();
    *AVAILABLE.get_or_init(|| {
        if std::env::var_os("QUASAR_FORCE_NO_HW_DECODE").is_some_and(|value| value != "0") {
            crate::log_line!(
                "photon-gstreamer: hardware VideoToolbox decode forced UNAVAILABLE by \
                 QUASAR_FORCE_NO_HW_DECODE"
            );
            return false;
        }
        // kCMVideoCodecType_H264 == 'avc1'
        let supported = hardware_decode_supported(*b"avc1");
        crate::log_line!(
            "photon-gstreamer: hardware VideoToolbox H.264 decode {} \
             (VTIsHardwareDecodeSupported)",
            if supported {
                "available"
            } else {
                "UNAVAILABLE — decode-dependent tests will skip"
            }
        );
        supported
    })
}

/// Describe the GStreamer runtime that actually loaded, for the evidence record (MED-23).
///
/// Every component is read from live plugin metadata rather than restated as a literal, so an
/// evidence file can never claim a revision the process did not run.
pub(crate) fn observed_dependency_revision() -> String {
    let mut parts = vec![gst::version_string().to_string()];
    for element in ["webrtcbin", "nicesrc", "vtdec_hw"] {
        if let Some(plugin) =
            gst::ElementFactory::find(element).and_then(|factory| factory.plugin())
        {
            parts.push(format!("{}-{}", plugin.plugin_name(), plugin.version()));
        }
    }
    parts.join("+")
}

/// Describe the presentation path this candidate will take, from the elements it resolved and
/// the surface it was configured with (MED-23).
pub(crate) fn observed_presentation_path(surface: NativeSurfaceKind) -> String {
    let decoder = gst::ElementFactory::find("vtdec_hw")
        .map(|factory| {
            format!(
                "{} ({}{})",
                factory.name(),
                factory
                    .metadata(gst::ELEMENT_METADATA_LONGNAME)
                    .unwrap_or("unknown"),
                // The factory resolving says only that the plugin loaded. A machine with no
                // hardware video decoder still has the element, and would report a decoder it
                // cannot actually run — so the identity says which it is.
                if hardware_decode_available() {
                    ""
                } else {
                    ", no hardware decode available"
                }
            )
        })
        .unwrap_or_else(|| "no hardware decoder".into());
    let presentation = match surface {
        NativeSurfaceKind::MetalLayer => "CPU-mapped NV12 -> shared Metal adapter",
        NativeSurfaceKind::Headless => "CPU-mapped NV12 -> null sink",
        other => return format!("{decoder} -> unsupported surface {other:?}"),
    };
    format!("{decoder} -> {presentation}")
}

#[derive(Default)]
struct PresentSlot {
    /// Frames, ticks and pacing: what each tick shows (#330, `present_schedule`).
    schedule: PresentSchedule,
    stop: bool,
    /// Pending surface reconfiguration (backing size + generation) the worker must apply before
    /// the next present. Latest-wins, like the frame slot.
    reconfigure: Option<(u32, u32, u64)>,
    /// A presentation sink to swap in before the next present, replacing whatever the worker is
    /// currently holding — the runtime headless-to-real-surface rebind (`CandidateCommand::
    /// RebindSurface`). Distinct from `reconfigure`: that resizes the surface the worker already
    /// has; this changes which surface (and which concrete `PresentSink`) it is. Latest-wins, like
    /// the other two slots, and checked first: a rebind changes what "the surface" even means, so
    /// it must land before any queued reconfigure or frame is interpreted against it.
    rebind: Option<Box<dyn PresentSink>>,
}

/// Turns Core Animation's presented-handler callbacks into the presentation metrics.
///
/// This is the only place `PresentIntervalMs`, `GlassToGlassMs` and the real time-to-first-frame
/// are produced: all three need the moment the drawable was actually scanned out, which `upload()`
/// cannot know because it returns after an asynchronous `commit()` (MED-14).
///
/// **This runs on a Core Animation callback thread and must never block.** The shared
/// [`LatencyInstrument`] mutex is taken by the present worker on every frame and by the 1 Hz
/// reporter; waiting on it here would stall the compositor's own bookkeeping behind media work.
/// So the state this needs lives in a lock only this thread touches, and the shared instrument is
/// updated with `try_lock` — samples that lose the race are buffered locally and folded in on a
/// later callback rather than dropped, so the distribution stays complete.
pub(crate) struct ScanoutTelemetry {
    latency: Arc<Mutex<LatencyInstrument>>,
    telemetry: Option<CandidateTelemetry>,
    /// Scanout bookkeeping, touched only by the presented handler.
    state: Mutex<ScanoutState>,
    /// Most recent on-screen inter-frame interval in microseconds, `0` until two frames have been
    /// scanned out. Read by the present worker as the staleness threshold (MED-16); an atomic so
    /// the worker never blocks on this thread either.
    present_interval_us: Arc<AtomicU64>,
    /// NCR-20's adaptive playout controller (MED-01), which descends on present sigma.
    ///
    /// It is fed from here rather than from the present worker because the worker only knows when
    /// a frame was *submitted*: `upload()` returns after an asynchronous `commit()`. A controller
    /// adapting on submit cadence would be reacting to a signal that stays smooth precisely when
    /// presentation is in trouble.
    present_health: PresentHealth,
}

/// How many scanout samples may wait for the shared instrument before the oldest are discarded.
/// At 120 fps this is ~2 s of backlog, far beyond any plausible lock hold.
const SCANOUT_PENDING_CAPACITY: usize = 256;

#[derive(Default)]
struct ScanoutState {
    /// `presentedTime` of the previous scanned-out drawable.
    previous_presented_s: Option<f64>,
    /// Scanouts observed while the shared instrument was busy: `(presented_time_s, age_at_report)`.
    pending_scanouts: VecDeque<(f64, Duration)>,
    /// Glass-to-glass samples observed while the shared instrument was busy.
    pending_g2g: VecDeque<f64>,
    /// Whether this layer has reported a real `presentedTime` at least once (#330).
    scanout_seen: bool,
}

/// Whether a presented callback with `presented_time_s` is a drawable Core Animation skipped.
///
/// A zero `presentedTime` means "not presented" only on a layer that reports scanout at all. The
/// GPUI window's layer reported zero for every drawable while the picture kept moving (lab,
/// #330): counting those as skips made `StaleFrameDrops` climb by about 57 a second on a healthy
/// 60 fps stream. So a zero counts as a skip only once the layer has proven it reports real times.
fn is_skipped_drawable(presented_time_s: f64, scanout_seen: bool) -> bool {
    presented_time_s <= 0.0 && scanout_seen
}

impl PresentedObserver for ScanoutTelemetry {
    fn on_presented(&self, sample: PresentedSample) {
        let now_host_s = crate::media_shared::latency::host_time_now_s();
        let mut interval_ms = None;
        let mut g2g_ms = None;
        let skipped;

        {
            let Ok(mut state) = self.state.lock() else {
                return;
            };
            skipped = is_skipped_drawable(sample.presented_time_s, state.scanout_seen);
            if sample.presented_time_s > 0.0 {
                state.scanout_seen = true;
                if let Some(previous) = state.previous_presented_s {
                    let delta = (sample.presented_time_s - previous) * 1000.0;
                    if delta > 0.0 {
                        interval_ms = Some(delta);
                        self.present_interval_us
                            .store((delta * 1000.0) as u64, Ordering::Relaxed);
                        // The playout controller adapts on this, not on submit cadence.
                        self.present_health.record_scanout_interval(delta);
                    }
                }
                state.previous_presented_s = Some(sample.presented_time_s);

                // Glass-to-glass, in one time base: the scanout timestamp is mapped onto the wall
                // clock through a single sampled anchor rather than by reading two clocks per
                // frame. Both remaining error sources are documented on
                // `host_time_to_unix_nanos` and restated in the report.
                if let Some(capture_unix_ns) = sample
                    .capture_ntp64
                    .and_then(crate::media_shared::latency::ntp64_to_unix_nanos)
                {
                    let scanout_unix_ns = crate::media_shared::latency::host_time_to_unix_nanos(
                        sample.presented_time_s,
                    );
                    // Exact integer subtraction, then one conversion to milliseconds.
                    let delta_ns = scanout_unix_ns - i128::from(capture_unix_ns);
                    g2g_ms = Some(delta_ns as f64 / 1e6);
                }
            } else {
                // A skipped drawable breaks the chain; the next interval must not span the gap.
                state.previous_presented_s = None;
            }

            let age_at_report =
                Duration::from_secs_f64((now_host_s - sample.presented_time_s).max(0.0));
            push_pending(
                &mut state.pending_scanouts,
                (sample.presented_time_s, age_at_report),
            );
            if let Some(g2g_ms) = g2g_ms {
                push_pending(&mut state.pending_g2g, g2g_ms);
            }

            // Never wait: if the instrument is busy the samples stay queued for the next callback.
            if let Ok(mut instrument) = self.latency.try_lock() {
                for (presented_time_s, age) in state.pending_scanouts.drain(..) {
                    instrument.on_scanout(presented_time_s, age);
                }
                for sample in state.pending_g2g.drain(..) {
                    instrument.record_glass_to_glass(sample);
                }
            }
        }

        let Some(telemetry) = &self.telemetry else {
            return;
        };
        let source = crate::media_candidate::MeasurementSource::PresentationAdapter;
        if let Some(interval_ms) = interval_ms {
            telemetry.try_metric(MetricName::PresentIntervalMs, source, interval_ms);
        }
        if skipped {
            // Core Animation skipped this drawable: work was submitted and never reached the panel.
            telemetry.try_metric(MetricName::StaleFrameDrops, source, 1.0);
        }
        if sample.presented_time_s <= 0.0 {
            return;
        }
        // Negative values can only mean sender/receiver clock skew; the instrument counts them
        // separately, and a percentile must never be computed over them.
        if let Some(g2g_ms) = g2g_ms.filter(|value| *value >= 0.0) {
            telemetry.try_metric(MetricName::GlassToGlassMs, source, g2g_ms);
        }
    }
}

/// Append to a bounded pending queue, discarding the oldest entry when it is full.
fn push_pending<T>(queue: &mut VecDeque<T>, value: T) {
    if queue.len() == SCANOUT_PENDING_CAPACITY {
        queue.pop_front();
    }
    queue.push_back(value);
}

#[derive(Clone, Default)]
pub(crate) struct PresentPacer {
    mailbox: Arc<(Mutex<PresentSlot>, Condvar)>,
}

impl PresentPacer {
    /// Hand a decoded frame to the present worker ([`PresentSchedule`]: latest-wins unpaced, a
    /// short FIFO paced).
    ///
    /// Returns `true` when this push **discarded an unpresented frame** — a real stale-frame drop,
    /// and one of the three latest-wins stages `StaleFrameDrops` has to account for (MED-16). The
    /// other two (the decoded-frame queue's `leaky=downstream` and the appsink's `drop=true`) are
    /// counted from the gaps in the decoder-exit numbers at the appsink (`UpstreamDrops`).
    pub(crate) fn push(&self, frame: PresentFrame) -> bool {
        let (lock, ready) = &*self.mailbox;
        if let Ok(mut slot) = lock.lock() {
            let evicted = slot.schedule.push(frame, Instant::now());
            ready.notify_one();
            return evicted > 0;
        }
        false
    }

    /// Queue a surface reconfiguration for the worker to apply on its next wake-up.
    pub(crate) fn reconfigure_surface(&self, width_px: u32, height_px: u32, generation: u64) {
        let (lock, ready) = &*self.mailbox;
        if let Ok(mut slot) = lock.lock() {
            slot.reconfigure = Some((width_px, height_px, generation));
            ready.notify_one();
        }
    }

    /// Queue a presentation sink to swap in on the worker's next wake-up (see `PresentSlot::
    /// rebind`'s field doc). A rebind queued while a previous, still-unapplied rebind is pending
    /// replaces it rather than compounding — only the newest surface a shell handed over matters.
    pub(crate) fn rebind_surface(&self, sink: Box<dyn PresentSink>) {
        let (lock, ready) = &*self.mailbox;
        if let Ok(mut slot) = lock.lock() {
            slot.rebind = Some(sink);
            ready.notify_one();
        }
    }

    pub(crate) fn set_paced(&self, enabled: bool) {
        let (lock, ready) = &*self.mailbox;
        if let Ok(mut slot) = lock.lock() {
            // Off trims the backlog to the newest frame; the worker reports what it discarded.
            slot.schedule.set_paced(enabled);
            ready.notify_one();
        }
    }

    pub(crate) fn tick(&self) {
        let (lock, ready) = &*self.mailbox;
        if let Ok(mut slot) = lock.lock() {
            if slot.schedule.tick(Instant::now()) {
                ready.notify_one();
            }
        }
    }

    /// Whether presentation is paced. Test use.
    #[cfg(test)]
    pub(crate) fn is_paced(&self) -> bool {
        let (lock, _) = &*self.mailbox;
        lock.lock().is_ok_and(|slot| slot.schedule.paced())
    }

    pub(crate) fn stop(&self) {
        let (lock, ready) = &*self.mailbox;
        if let Ok(mut slot) = lock.lock() {
            slot.stop = true;
            ready.notify_one();
        }
    }
}

/// Report `count` frames the present path discarded as `StaleFrameDrops`, with each one's age
/// when known.
fn report_drops(telemetry: Option<&CandidateTelemetry>, count: u64, ages: Option<&[Duration]>) {
    let Some(telemetry) = telemetry else {
        return;
    };
    if count == 0 {
        return;
    }
    let source = crate::media_candidate::MeasurementSource::PresentationAdapter;
    telemetry.metric(MetricName::StaleFrameDrops, source, count as f64);
    for age in ages.unwrap_or_default() {
        telemetry.metric(MetricName::FrameAgeMs, source, age.as_secs_f64() * 1000.0);
    }
}

/// Everything the Apple present path needs from the neutral engine.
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

/// The handles the engine keeps hold of once the present path is running.
pub(crate) struct PresentPath {
    /// Where the decode branch hands frames over, latest-wins.
    pub(crate) pacer: PresentPacer,
    /// Whether the sink can bind a VideoToolbox `CVPixelBuffer` without copying it.
    pub(crate) native_surface_supported: bool,
    /// The Metal render thread, joined at teardown.
    pub(crate) worker: Option<JoinHandle<()>>,
}

/// Start the Metal present thread and the pacer that feeds it.
///
/// The sink is moved onto the render thread: it is the only thread that touches the drawable, and
/// keeping it there is what lets the decode side stay a plain latest-wins hand-off.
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
    let present_pacer = PresentPacer::default();
    // Ask the sink, once, whether it can present a VideoToolbox surface without copying it.
    // The answer decides what `attach_video_branch` puts on the presentation queue, so the
    // decode side never produces a surface the present side would have to map (MED-02).
    let native_surface_supported = sink.accepts_native_surface();
    // And whether a scanout-timed first frame is still coming. See `reports_scanout`: a sink that
    // will report one must not have a submit-timed measurement published in its place. `mut`:
    // a runtime rebind (`WorkerStep::Rebind` below) can change which concrete sink is live, and
    // therefore this answer, mid-session — see that arm for why it re-reads it.
    let mut worker_reports_scanout = sink.reports_scanout();
    let worker_pacer = present_pacer.clone();
    let worker_latency = latency.clone();
    let worker_first = first_frame;
    let worker_observer = observer;
    let worker_telemetry = telemetry.clone();
    let worker_fatal = fatal_tx.clone();
    let worker_recovery = recovery.clone();
    // Shared with the present worker so the staleness gate uses the panel's real cadence
    // rather than an assumed refresh rate.
    let present_interval_us = Arc::new(AtomicU64::new(0));
    let worker_present_interval_us = present_interval_us.clone();
    let scanout_observer: Arc<dyn PresentedObserver> = Arc::new(ScanoutTelemetry {
        latency: latency.clone(),
        telemetry: telemetry.clone(),
        state: Mutex::new(ScanoutState::default()),
        present_interval_us,
        // NCR-20 (MED-01) adapts the playout buffer on present sigma. Feed it the *scanout*
        // interval: submit cadence returns before the frame reaches the panel, so a
        // controller driven by it would be adapting on the wrong signal.
        present_health: present_health.clone(),
    });
    let worker_present_health = present_health.clone();
    let present_worker = std::thread::Builder::new()
        .name("photon-gst-metal".into())
        .spawn(move || {
            // Boxed rather than kept as the bare generic `S`: a runtime rebind
            // (`WorkerStep::Rebind` below) swaps in a different concrete `PresentSink` — a
            // `NullMetalSink` this attach started headless with becoming a `CaMetalLayerSink` once
            // the shell's real surface arrives — and a plain `S`-typed local could never hold two
            // different concrete types across that reassignment.
            let mut sink: Box<dyn PresentSink> = Box::new(sink);
            // Scanout timing is reported asynchronously by Core Animation, so the observer is
            // installed on the sink rather than polled here (MED-14).
            sink.set_presented_observer(scanout_observer.clone());
            let mut previous_submitted_at: Option<Instant> = None;
            let mut reported_mismatch = false;
            // `photon-present:` per-second diagnostic (NCR present-path instrumentation). Makes
            // the app's present path — the one difference from `quasar-harness trace`'s headless
            // run — directly observable in the field: whether a real surface is attached, how the
            // drawable pool is doing, and whether this thread is keeping up with decode and with
            // the shell's pacing ticks. Purely additive: it reads counters the loop already
            // touches (or that were added alongside it) and never changes what gets presented.
            let mut diag = PresentWorkerDiagnostics::default();
            let mut last_diag_at = Instant::now();
            // The sink's own drawable counters are cumulative for its lifetime; the diagnostic
            // line reports the delta since the last window, so this is the snapshot to diff
            // against next time.
            let mut prev_surface = sink.surface_diagnostics();
            loop {
                enum WorkerStep {
                    Present {
                        frame: PresentFrame,
                        paced: bool,
                        /// Ages of the older frames the staleness gate skipped to reach `frame`.
                        skipped: Vec<Duration>,
                    },
                    Reconfigure { width_px: u32, height_px: u32, generation: u64 },
                    Rebind { sink: Box<dyn PresentSink> },
                    IdleTick {
                        missed: bool,
                    },
                    Exit,
                    /// The mailbox wait timed out with nothing to do — only reached while idle, so
                    /// the loop can still come up for air once a second to emit the diagnostic
                    /// even on a session presenting nothing at all.
                    DiagnosticTick,
                }

                let step = {
                    let (lock, ready) = &*worker_pacer.mailbox;
                    let mut slot = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                    loop {
                        // Checked before `reconfigure` and inside the wait loop, for the same
                        // reason `reconfigure` is checked before a frame: a rebind changes which
                        // surface is even live, so it must land before anything — a reconfigure
                        // included — is interpreted against whatever the worker was previously
                        // holding. Can arrive while the worker is idle, same as the other two.
                        if let Some(new_sink) = slot.rebind.take() {
                            break WorkerStep::Rebind { sink: new_sink };
                        }
                        // A pending surface change is applied before anything is rendered, so
                        // the next frame never lands in a stale texture cache or drawable
                        // configuration. Checked first, and inside the wait loop, because a
                        // reconfigure can arrive while the worker is idle.
                        if let Some((width_px, height_px, generation)) = slot.reconfigure.take()
                        {
                            break WorkerStep::Reconfigure {
                                width_px,
                                height_px,
                                generation,
                            };
                        }
                        if slot.stop {
                            break WorkerStep::Exit;
                        }
                        // The display interval: the layer's scanout interval when it reports one,
                        // else the shell's tick cadence (the GPUI layer reports no scanout time).
                        let scanout_us = worker_present_interval_us.load(Ordering::Relaxed);
                        let scanout = (scanout_us > 0).then(|| Duration::from_micros(scanout_us));
                        let paced = slot.schedule.paced();
                        let discarded = slot.schedule.take_discarded();
                        diag.frames_dropped_stale += discarded;
                        report_drops(worker_telemetry.as_ref(), discarded, None);
                        match slot.schedule.next(Instant::now(), scanout) {
                            ScheduleStep::Present {
                                frame,
                                paced,
                                skipped,
                            } => {
                                break WorkerStep::Present {
                                    frame,
                                    paced,
                                    skipped,
                                };
                            }
                            ScheduleStep::IdleTick { missed } => {
                                break WorkerStep::IdleTick { missed };
                            }
                            ScheduleStep::Wait(wake) => {
                                // The watchdog's wake, else the diagnostic interval.
                                let timeout = wake
                                    .unwrap_or(PRESENT_DIAGNOSTIC_INTERVAL)
                                    .min(PRESENT_DIAGNOSTIC_INTERVAL);
                                let (new_slot, timeout) = ready
                                    .wait_timeout(slot, timeout)
                                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                                slot = new_slot;
                                if timeout.timed_out() {
                                    diag.pacing_paced = paced;
                                    break WorkerStep::DiagnosticTick;
                                }
                            }
                        }
                    }
                };

                if last_diag_at.elapsed() >= PRESENT_DIAGNOSTIC_INTERVAL {
                    let surface = sink.surface_diagnostics();
                    log_present_diagnostics(&surface, &prev_surface, &diag);
                    prev_surface = surface;
                    diag = PresentWorkerDiagnostics::default();
                    last_diag_at = Instant::now();
                }

                let (frame, paced) = match step {
                    WorkerStep::DiagnosticTick => continue,
                    WorkerStep::Present {
                        frame,
                        paced,
                        skipped,
                    } => {
                        diag.frames_received += 1 + skipped.len() as u64;
                        diag.pacing_paced = paced;
                        diag.frames_dropped_stale += skipped.len() as u64;
                        report_drops(worker_telemetry.as_ref(), skipped.len() as u64, Some(&skipped));
                        (frame, paced)
                    }
                    WorkerStep::Rebind { sink: new_sink } => {
                        // The old sink (typically `NullMetalSink`, headless) is simply dropped —
                        // it owns nothing the new one needs, unlike `reconfigure_surface`, which
                        // mutates the *same* sink's cached state in place.
                        sink = new_sink;
                        sink.set_presented_observer(scanout_observer.clone());
                        // Re-read alongside the observer reinstall: `reports_scanout` answers for
                        // *this* sink, and a headless->Metal rebind changes it from `false`
                        // (`NullMetalSink`) to `true` (`CaMetalLayerSink`). Stale `false` here
                        // would publish the post-rebind first frame on the submit clock (below,
                        // `if !worker_reports_scanout`) and permanently discard the real scanout
                        // reading that arrives moments later for it — the same
                        // submit-vs-scanout mislabeling `reports_scanout`'s own doc warns about,
                        // just reached by a rebind instead of by never overriding the default.
                        worker_reports_scanout = sink.reports_scanout();
                        crate::log_line!(
                            "photon-present: presentation sink replaced with the shell's real surface"
                        );
                        if let Some(telemetry) = &worker_telemetry {
                            telemetry.event(CandidateEvent::Diagnostic {
                                message: "presentation sink replaced with the shell's real surface"
                                    .into(),
                            });
                        }
                        // The new sink's own counters start at zero; diff against them, not the
                        // previous sink's, or the next diagnostic line reports a spurious negative
                        // delta.
                        prev_surface = sink.surface_diagnostics();
                        continue;
                    }
                    WorkerStep::Reconfigure {
                        width_px,
                        height_px,
                        generation,
                    } => {
                        // `generation` is logged/reported, not yet compared against a stored
                        // "current" value -- see `CandidateCommand::ReconfigureSurface`'s doc
                        // comment for why an actual staleness check isn't needed today.
                        crate::log_line!(
                            "photon-gstreamer: surface generation {generation}: rebinding presentation to {width_px}x{height_px} backing pixels"
                        );
                        sink.reconfigure_surface(width_px, height_px);
                        if let Some(telemetry) = &worker_telemetry {
                            telemetry.event(CandidateEvent::Diagnostic {
                                message: format!(
                                    "presentation surface reconfigured: generation {generation},                                          {width_px}x{height_px} backing pixels"
                                ),
                            });
                        }
                        continue;
                    }
                    WorkerStep::IdleTick { missed } => {
                        // Only a paced worker consumes ticks. Without this, a window of idle
                        // ticks before the first frame logged `paced=false` (#330).
                        diag.pacing_paced = true;
                        // An empty tick is a miss only when a frame was due: a 60 fps stream
                        // on a 120 Hz display leaves every other tick empty by design.
                        if missed {
                            diag.missed_ticks += 1;
                            if let Ok(mut instrument) = worker_latency.lock() {
                                instrument.on_pacing_tick(false);
                            }
                        }
                        continue;
                    }
                    WorkerStep::Exit => break,
                };
                let present_started = Instant::now();
                let upload_result = sink.upload(&frame);
                diag.max_present_ms = diag
                    .max_present_ms
                    .max(present_started.elapsed().as_secs_f64() * 1000.0);
                match upload_result {
                    Ok(outcome) if outcome.skipped => {
                        // The sink declined the frame (degenerate dimensions). Nothing was
                        // submitted, so it is neither a presented frame nor a zero-copy one.
                        if paced {
                            if let Ok(mut instrument) = worker_latency.lock() {
                                instrument.on_pacing_tick(false);
                            }
                        }
                    }
                    Ok(outcome) => {
                        diag.frames_presented += 1;
                        let submitted_at = Instant::now();
                        if let Some(mismatch) = outcome.mismatch {
                            // The surface's own sample layout disagreed with the caps. The
                            // surface wins (it is what the GPU sampled), but one of the two is
                            // wrong and the evidence must say so — once, not per frame.
                            if !reported_mismatch {
                                reported_mismatch = true;
                                crate::log_line!(
                                    "photon-gstreamer: decoded surface disagrees with caps: {mismatch:?}; \
                                     rendering from the surface"
                                );
                                if let Some(telemetry) = &worker_telemetry {
                                    telemetry.event(CandidateEvent::Diagnostic {
                                        message: format!(
                                            "IOSurface sample layout disagrees with the decoder's caps \
                                             ({mismatch:?}); the surface is authoritative and was used"
                                        ),
                                    });
                                }
                            }
                        }
                        if let Ok(mut instrument) = worker_latency.lock() {
                            instrument.on_presented_frame();
                            if paced {
                                instrument.on_pacing_tick(true);
                            }
                            instrument.on_present_cost(
                                present_started.elapsed().as_secs_f64() * 1000.0,
                            );
                        }
                        if let Some(telemetry) = &worker_telemetry {
                            let source =
                                crate::media_candidate::MeasurementSource::PresentationAdapter;
                            // What this frame *actually* cost the CPU: 0 on the native
                            // IOSurface path, one per plane on the software fallback. Emitted
                            // per frame so `FullFrameCpuCopies` describes the shipped path
                            // rather than a count of frames that happened to be mapped.
                            telemetry.metric(
                                MetricName::FullFrameCpuCopies,
                                source,
                                f64::from(outcome.cpu_copies),
                            );
                            // Age at the moment the frame was handed to the GPU, measured from
                            // the decoder's src pad, and the slice of it spent on the present
                            // queue.
                            telemetry.metric(
                                MetricName::FrameAgeMs,
                                source,
                                frame.timings.decoded_at.elapsed().as_secs_f64() * 1000.0,
                            );
                            telemetry.metric(
                                MetricName::QueueToPresentMs,
                                source,
                                frame.timings.queued_at.elapsed().as_secs_f64() * 1000.0,
                            );
                            if let Some(previous) = previous_submitted_at.replace(submitted_at) {
                                let submit_interval_ms =
                                    submitted_at.duration_since(previous).as_secs_f64() * 1000.0;
                                // Submit cadence, under its own name. The on-screen cadence is
                                // emitted from the presented handler as `PresentIntervalMs`.
                                telemetry.metric(
                                    MetricName::PresentSubmitIntervalMs,
                                    source,
                                    submit_interval_ms,
                                );
                                // NCR-20: the playout controller's fallback series. Ignored
                                // outright once anything has been scanned out, so on a real
                                // display this call costs one atomic-free lock and nothing
                                // else; headless, it is the only cadence that exists.
                                worker_present_health.record_submit_interval(submit_interval_ms);
                            }
                        } else {
                            if let Some(previous) = previous_submitted_at.replace(submitted_at) {
                                worker_present_health.record_submit_interval(
                                    submitted_at.duration_since(previous).as_secs_f64() * 1000.0,
                                );
                            }
                        }
                        if !worker_first.swap(true, Ordering::SeqCst) {
                            // A real decoded/presented frame proves the video path recovered,
                            // even if libnice's selected-pair notification is late. Clear the
                            // startup-restart deadline before it can fail healthy playback.
                            complete_recovery(
                                PeerConnectionId::Video,
                                &worker_observer,
                                worker_telemetry.as_ref(),
                                &worker_recovery,
                            );
                            worker_observer
                                .on_conn_event(ConnEvent::Connected(PeerConnectionId::Video));
                            worker_observer.on_conn_event(ConnEvent::FirstFrame);
                            // Publish the measurement here, not on the next stats tick, *when
                            // nothing better is coming*. The tick is once a second, so a session
                            // that ends shortly after its first frame decoded one and reported no
                            // time for it -- two to four cycles in a hundred on a lab-host soak
                            // (#153).
                            //
                            // Only for a sink that will never report scanout, though. At this
                            // instant the frame has been submitted and not yet scanned out, so
                            // the only reading available is the submit clock; publishing it on a
                            // display run would label a time-to-glass with a time that is not
                            // one, and the real scanout reading arriving milliseconds later would
                            // find the metric already taken.
                            if !worker_reports_scanout {
                                if let Some((first_frame_ms, source)) = worker_latency
                                    .lock()
                                    .ok()
                                    .and_then(|instrument| instrument.first_frame_measurement())
                                {
                                    worker_observer
                                        .on_first_frame_measured(first_frame_ms, source);
                                }
                            }
                            if let Some(telemetry) = &worker_telemetry {
                                telemetry.event(CandidateEvent::FirstFrame);
                            }
                        }
                    }
                    Err(error) => {
                        if paced {
                            if let Ok(mut instrument) = worker_latency.lock() {
                                instrument.on_pacing_tick(false);
                            }
                        }
                        let _ = worker_fatal.send(FatalReason::Pipeline(format!("Metal present failed: {error}")));
                        break;
                    }
                }
            }
        })?;

    Ok(PresentPath {
        pacer: present_pacer,
        native_surface_supported,
        worker: Some(present_worker),
    })
}

/// Emit the `photon-present:` per-second diagnostic line: what the present worker actually did in
/// the last window, and — via [`PresentSink::surface_diagnostics`] — what it is presenting into.
///
/// `attached=false` is the loud version of the silent failure this instrumentation exists for: a
/// session that decodes and plays audio fine while showing a black surface, because the engine
/// was ever attached against the headless placeholder surface rather than the shell's real
/// `CAMetalLayer` (see `NativeSurfaceKind::Headless` / `NullMetalSink` in `start_session`) and
/// nothing after that point renders anything into the panel.
fn log_present_diagnostics(
    surface: &crate::media_shared::present::SurfaceDiagnostics,
    prev_surface: &crate::media_shared::present::SurfaceDiagnostics,
    diag: &PresentWorkerDiagnostics,
) {
    crate::log_line!(
        "photon-present: attached={} drawable={}x{} format={} scale={:.2} \
         drawables_last_1s[acquired={} presented={} timeouts={}] \
         frames_last_1s[received={} presented={} dropped_stale={} missed_ticks={}] \
         max_present_ms={:.2} paced={}",
        surface.attached,
        surface.drawable_size.0,
        surface.drawable_size.1,
        surface.pixel_format,
        surface.contents_scale,
        surface
            .drawables_acquired
            .saturating_sub(prev_surface.drawables_acquired),
        surface
            .drawables_presented
            .saturating_sub(prev_surface.drawables_presented),
        surface
            .drawable_acquire_timeouts
            .saturating_sub(prev_surface.drawable_acquire_timeouts),
        diag.frames_received,
        diag.frames_presented,
        diag.frames_dropped_stale,
        diag.missed_ticks,
        diag.max_present_ms,
        diag.pacing_paced,
    );
}

/// Build and link the Apple presentation tail of the video branch.
///
/// Apple presents through the shared Metal adapter rather than through a GStreamer video sink, so
/// the tail is `capsfilter -> appsink`: the engine pulls each decoded sample, takes the
/// VideoToolbox `CVPixelBuffer` off it without a copy where it can, and hands it to the present
/// pacer. Everything the callback below measures — the CPU-copy count, stale-frame drops, the
/// glass-to-glass capture timestamp — is bookkeeping the neutral engine defined and this platform
/// fills in.
pub(crate) fn attach_video_tail(ctx: VideoTailContext) -> anyhow::Result<Vec<gst::Element>> {
    let VideoTailContext {
        latency,
        cpu_maps,
        telemetry,
        native_surface_supported,
        present_pacer,
        fatal_tx,
        decoded_at,
        decoded_seq,
        capture_times,
    } = ctx;
    let capsfilter = gst::ElementFactory::make("capsfilter")
        .property("caps", decoded_video_caps())
        .build()?;
    let appsink = gst::ElementFactory::make("appsink")
        .property("sync", false)
        .property("max-buffers", 1u32)
        .property("drop", true)
        .build()?
        .downcast::<gst_app::AppSink>()
        .map_err(|_| anyhow::anyhow!("appsink factory returned another type"))?;

    let sink_decoded_at = decoded_at;
    let sink_capture_times = capture_times;
    let upstream_drops = Arc::new(Mutex::new(super::video::UpstreamDrops::default()));
    let native_path_logged = Arc::new(AtomicBool::new(false));
    let sink_telemetry = telemetry.clone();
    appsink.set_callbacks(
    gst_app::AppSinkCallbacks::builder()
        .new_sample(move |sink| {
            let sample = sink.pull_sample().map_err(|_| gst::FlowError::Eos)?;
            let info = match decoded_video_info(&sample) {
                Ok(info) => info,
                Err(error) => {
                    let _ = fatal_tx.send(FatalReason::Pipeline(format!(
                        "decoded sample metadata failed: {error:#}"
                    )));
                    return Err(gst::FlowError::Error);
                }
            };
            if let Ok(mut instrument) = latency.lock() {
                instrument.on_decoded_frame(info.width(), info.height());
            }

            let pts_ns = sample.buffer().and_then(|buffer| buffer.pts()).map(|pts| pts.nseconds());
            let sequence = pts_ns
                .and_then(|pts| decoded_seq.lock().ok().and_then(|mut seqs| seqs.take(pts)));
            let dropped_upstream = upstream_drops
                .lock()
                .map(|mut drops| drops.on_arrival(sequence))
                .unwrap_or(0);
            let decoded_at = pts_ns
                .and_then(|pts| {
                    sink_decoded_at
                        .lock()
                        .ok()
                        .and_then(|mut exits| exits.take(pts))
                })
                .unwrap_or_else(Instant::now);
            let capture_ntp64 = pts_ns.and_then(|pts| {
                sink_capture_times
                    .lock()
                    .ok()
                    .and_then(|mut times| times.take(pts))
            });

            let surface = match frame_surface_from_sample(&sample, &info, native_surface_supported) {
                Ok(surface) => surface,
                Err(error) => {
                    let _ = fatal_tx.send(FatalReason::Pipeline(format!(
                        "decoded frame handoff failed: {error:#}"
                    )));
                    return Err(gst::FlowError::Error);
                }
            };
            if surface.is_zero_copy() {
                if !native_path_logged.swap(true, Ordering::SeqCst) {
                    crate::log_line!(
                        "photon-gstreamer: zero-copy present active (VideoToolbox IOSurface -> CVMetalTextureCache); full-frame CPU copies = 0"
                    );
                }
            } else {
                let maps = cpu_maps.fetch_add(1, Ordering::Relaxed) + 1;
                if maps == 1 || maps.is_multiple_of(600) {
                    crate::log_line!(
                        "photon-gstreamer: software present fallback: full-frame CPU map/copy count={maps}"
                    );
                }
            }

            // Bench mode: the marker crop, read as the frame goes to the pacer (`bench_read`).
            if let Some(tap) = super::bench_tap() {
                super::bench_read::offer(&tap, &surface, || {
                    crate::timing::SystemTime::now()
                        .duration_since(crate::timing::UNIX_EPOCH)
                        .map(|elapsed| elapsed.as_secs_f64() * 1000.0)
                        .unwrap_or(0.0)
                });
            }
            let now = Instant::now();
            let frame = PresentFrame {
                surface,
                colorimetry: colorimetry_from_info(&info),
                timings: FrameTimings {
                    decoded_at,
                    queued_at: now,
                    capture_ntp64,
                },
            };
            let overwrote = present_pacer.push(frame);

            // Stale-frame accounting across all three latest-wins stages: the gaps in the
            // decoder-exit numbers (queue and appsink) plus the pacer's eviction (#330).
            let dropped = dropped_upstream + u64::from(overwrote);
            if let (Some(telemetry), true) = (&sink_telemetry, dropped > 0) {
                telemetry.metric(
                    MetricName::StaleFrameDrops,
                    crate::media_candidate::MeasurementSource::PresentationAdapter,
                    dropped as f64,
                );
            }
            Ok(gst::FlowSuccess::Ok)
        })
        .build(),
);

    Ok(vec![capsfilter, appsink.upcast::<gst::Element>()])
}

/// Read the frame's colorimetry from the decoder's caps instead of assuming 8-bit BT.709 limited.
///
/// GStreamer's `VideoInfo` carries the matrix, range and transfer function the bitstream declared,
/// and the format's own bit depth. Feeding those to the render path is what makes BT.601 content,
/// full-range content and 10-bit/HDR content convert correctly rather than merely display
/// (MED-09).
pub(crate) fn colorimetry_from_info(info: &gst_video::VideoInfo) -> FrameColorimetry {
    use gst_video::{VideoColorMatrix, VideoColorRange, VideoTransferFunction};
    let colorimetry = info.colorimetry();
    let matrix = match colorimetry.matrix() {
        VideoColorMatrix::Bt601 => ColorMatrix::Bt601,
        VideoColorMatrix::Smpte240m => ColorMatrix::Smpte240m,
        VideoColorMatrix::Bt2020 => ColorMatrix::Bt2020,
        // BT.709 for anything else, including `Unknown`: it is what Quasar's encoders target and
        // what an unlabelled HD stream is overwhelmingly likely to be.
        _ => ColorMatrix::Bt709,
    };
    let range = match colorimetry.range() {
        VideoColorRange::Range0_255 => ColorRange::Full,
        _ => ColorRange::Limited,
    };
    let transfer = match colorimetry.transfer() {
        VideoTransferFunction::Smpte2084 => ColorTransfer::Pq,
        VideoTransferFunction::AribStdB67 => ColorTransfer::Hlg,
        _ => ColorTransfer::Sdr,
    };
    FrameColorimetry {
        matrix,
        range,
        transfer,
        bit_depth: bit_depth_of(info.format()),
    }
}

/// Bits per component of a decoded format. Only the formats the capsfilter accepts are relevant.
fn bit_depth_of(format: gst_video::VideoFormat) -> u8 {
    match format {
        gst_video::VideoFormat::P01010le | gst_video::VideoFormat::P01010be => 10,
        _ => 8,
    }
}

/// Take one decoded sample to the presentation seam, preferring the zero-copy route.
///
/// When the sink can bind an IOSurface, the `CVPixelBuffer` VideoToolbox produced is retained and
/// handed over untouched — no map, no readback, no upload. Only when that is unavailable (the
/// operator forced the CPU reference convert, or this buffer somehow did not carry a Core Video
/// image) does the branch fall back to copying the planes, and that fallback is counted.
pub(crate) fn frame_surface_from_sample(
    sample: &gst::Sample,
    info: &gst_video::VideoInfo,
    native_surface_supported: bool,
) -> anyhow::Result<FrameSurface> {
    if native_surface_supported {
        if let Some(native) = native_surface_from_sample(sample, info)? {
            return Ok(FrameSurface::CvPixelBuffer(native));
        }
    }
    Ok(FrameSurface::Pixels(sample_to_pixels(sample, info)?))
}

/// Extract the `CVPixelBuffer` the `applemedia` decoder attached to this buffer, if any.
///
/// GStreamer's VideoToolbox decoder wraps its output in a `GstCoreVideoMeta`, whose layout is a
/// `GstMeta` header followed by `CVBufferRef cvbuf` and `CVImageBufferRef pixbuf`. That struct is
/// plugin-internal — the `applemedia` symbols are not exported and no public header ships it — so
/// the field is read by offset, which is only defensible because of what is checked around it:
///
/// * the meta is located by its **registered API type name**, never by position;
/// * the read is kept in bounds by the meta's own published `info->size` (a bounds check — it says
///   nothing about where the fields are, only that the offset is inside the allocation);
/// * the recovered pointer is confirmed to be a live `CVPixelBuffer` with `CFGetTypeID` before any
///   Core Video call is made on it;
/// * that pixel buffer is required to be IOSurface-backed, and to have the **same dimensions the
///   caps negotiated** — the one check that would actually catch the offset pointing at a valid
///   but *different* Core Video object.
///
/// Any of these failing returns `Ok(None)` and the caller takes the counted software path, so an
/// ABI change in a future GStreamer degrades the copy count rather than the process.
fn native_surface_from_sample(
    sample: &gst::Sample,
    info: &gst_video::VideoInfo,
) -> anyhow::Result<Option<CvPixelBufferFrame>> {
    let buffer = sample
        .buffer()
        .ok_or_else(|| anyhow::anyhow!("decoded sample has no buffer"))?;
    let Some(pixel_buffer) = core_video_pixel_buffer(buffer) else {
        return Ok(None);
    };
    // A pixel buffer that is not IOSurface-backed cannot be aliased into a Metal texture without a
    // copy, so it does not qualify as zero-copy and must not be reported as one.
    if !crate::media_shared::metal_render::is_io_surface_backed(&pixel_buffer) {
        return Ok(None);
    }
    let frame = CvPixelBufferFrame::from_retained(pixel_buffer);
    let (width, height) = frame.dims();
    if (width, height) != (info.width(), info.height()) {
        // The surface does not describe this sample. Either the offset read reached a different
        // Core Video object, or the decoder is handing on a buffer that disagrees with its own
        // caps; either way, binding textures over it would sample the wrong memory.
        crate::log_line!(
            "photon-gstreamer: CVPixelBuffer is {width}x{height} but caps negotiated {}x{}; \
             falling back to the counted software path",
            info.width(),
            info.height()
        );
        return Ok(None);
    }
    Ok(Some(frame))
}

/// The `GstCoreVideoMeta` API type name registered by the `applemedia` plugin.
const CORE_VIDEO_META_API: &str = "GstCoreVideoMetaAPI";
/// Byte offset of `GstCoreVideoMeta::pixbuf` — the `GstMeta` header (`flags` + `info`, 16 bytes on
/// 64-bit) plus the preceding `cvbuf` pointer.
const CORE_VIDEO_META_PIXBUF_OFFSET: usize = 24;

/// Recover and retain the `CVPixelBuffer` behind a decoded `GstBuffer`, or `None` when this buffer
/// does not carry one in the layout this code understands.
fn core_video_pixel_buffer(
    buffer: &gst::BufferRef,
) -> Option<objc2_core_foundation::CFRetained<objc2_core_video::CVPixelBuffer>> {
    let api = glib::Type::from_name(CORE_VIDEO_META_API)?;
    let meta = buffer
        .iter_meta::<gst::Meta>()
        .find(|meta| meta.api() == api)?;
    // `gst::Meta` is `#[repr(transparent)]` over `GstMeta`, so this is the meta the plugin wrote.
    let raw: *const gst::ffi::GstMeta = &*meta as *const gst::Meta as *const gst::ffi::GstMeta;
    // SAFETY: `raw` points at a live `GstMeta` owned by `buffer`; `info` is the meta's own
    // registration record and is valid for as long as the meta is.
    let declared_size = unsafe { (*(*raw).info).size };
    if declared_size < CORE_VIDEO_META_PIXBUF_OFFSET + std::mem::size_of::<*mut std::ffi::c_void>()
    {
        // Bounds only: a meta smaller than the offset about to be read means the plugin's struct
        // changed and the read would run past the allocation. It does not confirm the field is
        // where we think it is — the `CFGetTypeID` and dimension checks do that.
        return None;
    }
    // SAFETY: the read is inside `declared_size`, checked above, and at the documented offset of
    // `GstCoreVideoMeta::pixbuf`.
    let candidate = unsafe {
        raw.cast::<u8>()
            .add(CORE_VIDEO_META_PIXBUF_OFFSET)
            .cast::<*mut objc2_core_video::CVPixelBuffer>()
            .read()
    };
    let candidate = std::ptr::NonNull::new(candidate)?;
    // SAFETY: `candidate` came from a `GstCoreVideoMeta`, whose `pixbuf` field is a Core Video
    // image buffer the plugin keeps alive for the meta's lifetime; `CFGetTypeID` then confirms the
    // object really is a `CVPixelBuffer` before any Core Video call is made on it.
    let type_id = unsafe {
        objc2_core_foundation::CFGetTypeID(Some(
            &*candidate.as_ptr().cast::<objc2_core_foundation::CFType>(),
        ))
    };
    if type_id != objc2_core_video::CVPixelBufferGetTypeID() {
        return None;
    }
    // SAFETY: confirmed to be a live `CVPixelBuffer`; retain it so it outlives the GStreamer sample.
    Some(unsafe { objc2_core_foundation::CFRetained::retain(candidate) })
}

/// Software fallback: map the decoded frame and repack its planes into tightly-packed byte
/// buffers. Each plane is a full-frame CPU copy; the caller counts them.
fn sample_to_pixels(
    sample: &gst::Sample,
    info: &gst_video::VideoInfo,
) -> anyhow::Result<FramePixels> {
    if info.format() != gst_video::VideoFormat::Nv12 {
        // `FramePixels` is an 8-bit currency. A 10-bit frame can only reach the software path if
        // the operator forced the CPU convert, and silently truncating it to 8 bits would be worse
        // than saying so.
        return Err(anyhow::anyhow!(
            "the software present fallback handles NV12 only, received {}; \
             unset QUASAR_GPU_CONVERT to use the zero-copy path",
            info.format()
        ));
    }
    let buffer = sample
        .buffer()
        .ok_or_else(|| anyhow::anyhow!("decoded sample has no buffer"))?;
    let frame = gst_video::VideoFrameRef::from_buffer_ref_readable(buffer, info)?;
    let width = info.width();
    let height = info.height();
    let strides = frame.plane_stride();
    let y = copy_rows(frame.plane_data(0)?, strides[0], width, height)?;
    let uv = copy_rows(frame.plane_data(1)?, strides[1], width, height.div_ceil(2))?;
    Ok(FramePixels::Nv12 {
        width,
        height,
        y,
        uv,
    })
}

pub(crate) fn copy_rows(
    source: &[u8],
    stride: i32,
    width: u32,
    rows: u32,
) -> anyhow::Result<Vec<u8>> {
    if stride < width as i32 || stride < 0 {
        return Err(anyhow::anyhow!(
            "invalid decoded plane stride {stride} for width {width}"
        ));
    }
    let stride = stride as usize;
    let width = width as usize;
    let rows = rows as usize;
    if rows > 0 && source.len() < (rows - 1) * stride + width {
        return Err(anyhow::anyhow!(
            "decoded plane is shorter than its advertised layout"
        ));
    }
    let mut packed = Vec::with_capacity(width * rows);
    for row in source.chunks(stride).take(rows) {
        packed.extend_from_slice(&row[..width]);
    }
    Ok(packed)
}

/// Build the host->client audio sink at the given depths, optionally pinned to one output device.
///
/// One definition, used both when the branch is built and when the device changes, so the two
/// can never disagree about how the sink is configured.
///
/// `buffer-time` and `latency-time` come from the [`crate::delay_budget`] (#209/#217).
/// `osxaudiosink` is a `GstAudioBaseSink`, so both are `Integer64` microseconds and both default
/// to something this client never chose — 200 000 and 10 000. The 200 ms ring is the term the
/// #209 A/B is about: it sat outside every latency calculation in this codebase precisely because
/// nothing set it. They are latched when the sink opens the device, which is why a device swap
/// rebuilds the sink through this same function rather than reconfiguring one in place.
///
/// `provide-clock=false`: a clocked audio sink offers the pipeline clock and GStreamer prefers an
/// audio clock over anything else. Both pipelines are already pinned to one shared
/// `GstSystemClock` (MED-04 review item 5), so this sink's clock would never be selected — but
/// providing one at all means removing the sink posts `CLOCK_LOST` for a clock nothing was using.
pub(crate) fn build_audio_sink(
    device_uid: Option<&str>,
    depths: &AudioDepths,
) -> anyhow::Result<gst::Element> {
    let sink = gst::ElementFactory::make("osxaudiosink")
        // Stable name: the old sink is removed before the new one is added, so reusing it is
        // safe, and it keeps `pipeline.by_name("audio-sink")` meaning the current sink.
        .name("audio-sink")
        .property("sync", depths.sink_sync)
        .property("provide-clock", false)
        .property("buffer-time", depths.sink_buffer_time_us as i64)
        .property("latency-time", depths.sink_latency_time_us as i64)
        .build()?;
    // Nullable: null is the property's documented "no preference", i.e. the system default.
    if sink.find_property("unique-id").is_some() {
        sink.set_property("unique-id", device_uid);
    }
    Ok(sink)
}

/// Attach the engine to an Apple presentation surface.
///
/// The candidate contract is surface-kind-agnostic; this is where a kind becomes a concrete sink.
/// A kind this platform has no sink for is a contract error, not a silent software fallback.
pub(crate) fn start_session(
    connect_url: String,
    surface: crate::media_candidate::NativeSurface,
    observer: Arc<dyn SessionObserver>,
    telemetry: CandidateTelemetry,
    config: crate::media_candidate::CandidateConfig,
    reattach: bool,
    terms: super::SessionTerms,
) -> Result<InteractiveSession, CandidateFailure> {
    match surface.kind {
        NativeSurfaceKind::Headless => InteractiveSession::start_instrumented(
            connect_url,
            NullMetalSink::default(),
            observer,
            Some(telemetry),
            config,
            reattach,
            terms,
        ),
        NativeSurfaceKind::MetalLayer => {
            // SAFETY: NativeSurface validates a non-null CAMetalLayer handle and the harness
            // owns its generation for the configured candidate lifetime.
            let sink = unsafe { CaMetalLayerSink::from_layer_ptr(surface.handle) }
                .map_err(|error| CandidateFailure::Media(error.to_string()))?;
            InteractiveSession::start_instrumented(
                connect_url,
                sink,
                observer,
                Some(telemetry),
                config,
                reattach,
                terms,
            )
        }
        other => {
            return Err(CandidateFailure::Contract(format!(
                "the Apple GStreamer engine cannot attach a {other:?} surface"
            )));
        }
    }
    .map_err(|error| CandidateFailure::Media(error.to_string()))
}

/// Build a fresh presentation sink from `surface` and hand it to `pacer` to swap in on its next
/// wake-up — the live half of `CandidateCommand::RebindSurface`. See `PresentSlot::rebind`'s field
/// doc for why this changes *which sink* rather than reconfiguring the one already running.
/// One limitation this does **not** address: `native_surface_supported` (whether the decode
/// branch hands the present worker a zero-copy `CVPixelBuffer` or maps it to `FramePixels` first)
/// is asked once, at `spawn_present_path` time, from whichever sink the attach started with — see
/// that function's `sink.accepts_native_surface()` call. A rebind changes the *live* sink but not
/// that earlier decision, so a session that started headless (`NullMetalSink::accepts_native_surface`
/// is `true`, same as `CaMetalLayerSink`'s GPU path) is unaffected in practice today — both answer
/// the same way — but a future sink that answered differently would rebind onto a present path
/// still built for the old answer. Re-deciding it live is a real change to `attach_video_branch`'s
/// own setup, not something this command can retrofit from the present worker side.
pub(crate) fn rebind_presentation_surface(
    pacer: &PresentPacer,
    surface: &crate::media_candidate::NativeSurface,
) -> Result<(), CandidateFailure> {
    match surface.kind {
        NativeSurfaceKind::MetalLayer => {
            // SAFETY: `from_layer_ptr` itself checks `surface.handle` for null and returns
            // `Err` rather than proceeding (see its own `NonNull::new(...).ok_or_else(...)`) —
            // this call cannot pass it a null pointer un-checked. The remaining, unchecked half
            // of the contract is the caller's: the shell (via `attach_metal_layer`) must keep the
            // `CAMetalLayer` this pointer names alive for the session, the same as `start_session`'s
            // `MetalLayer` arm above already requires.
            let sink = unsafe { CaMetalLayerSink::from_layer_ptr(surface.handle) }
                .map_err(|error| CandidateFailure::Media(error.to_string()))?;
            pacer.rebind_surface(Box::new(sink));
            Ok(())
        }
        other => Err(CandidateFailure::Contract(format!(
            "the Apple GStreamer engine cannot rebind to a {other:?} surface"
        ))),
    }
}

// The engine tests that are genuinely Apple's: the present scheduler's decision table, the
// software-fallback plane repack, `CVPixelBuffer` extraction, VideoToolbox's AV1 codec-data
// requirement, and the patched `applemedia` marker. They live here rather than in the engine
// because every one of them names a symbol this file defines — moving them was what let the other
// fifty-six run on Linux (#140).
#[cfg(all(
    test,
    any(target_os = "macos", target_os = "ios", target_os = "tvos"),
    feature = "gstreamer-macos"
))]
mod tests {
    // `super::*` is this adapter *and*, through its own imports, the engine items these tests
    // build pipelines out of.
    use super::*;
    use crate::media_gstreamer::tests::skip_without_hardware_decode;
    use crate::media_shared::present::PresentOutcome;

    /// No library's modules or configuration come from outside the bundle.
    #[cfg(target_os = "macos")]
    #[test]
    fn modules_and_configuration_are_in_the_bundle() {
        let contents = std::path::Path::new("/a folder/Photon.app/Contents");
        let places: Vec<_> = runtime_places(contents).collect();
        assert_eq!(
            places,
            [
                ("GIO_MODULE_DIR", contents.join("PlugIns/gio-modules")),
                ("OPENSSL_CONF", contents.join("Resources/openssl.cnf")),
            ]
        );
        // GStreamer scans that folder for plugins of its own.
        let plugins = contents.join("PlugIns/gstreamer");
        assert!(!places.iter().any(|(_, place)| place.starts_with(&plugins)));
        assert!(places.iter().all(|(_, place)| place.starts_with(contents)
            && !place
                .components()
                .any(|part| part == std::path::Component::ParentDir)));
    }

    /// In a bundle each variable is set over the value that a shell exported, or removed, and without one
    /// all are left alone. The environment belongs to the whole process, so each case is a process of its
    /// own: this test again, started from the place of the program in a made-up bundle, with an empty home
    /// folder. `scripts/release/test_macos_stun_signing.py --probe` tries the built app itself.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_bundle_sets_where_its_libraries_look() {
        const CONTENTS: &str = "PHOTON_TEST_CONTENTS";
        const EXPORTED: &str = "/nowhere";
        let variables = || {
            RUNTIME_PLACES
                .iter()
                .map(|(variable, _)| *variable)
                .chain(RUNTIME_REMOVED)
        };
        if let Some(contents) = std::env::var_os(CONTENTS) {
            configure_plugin_environment();
            let now: Vec<_> = variables().map(std::env::var_os).collect();
            let expected: Vec<Option<std::ffi::OsString>> = if contents.is_empty() {
                variables().map(|_| Some(EXPORTED.into())).collect()
            } else {
                let contents = std::path::Path::new(&contents);
                vec![
                    Some(contents.join("PlugIns/gio-modules").into()),
                    Some(contents.join("Resources/openssl.cnf").into()),
                    None,
                ]
            };
            assert_eq!(now, expected);
            return;
        }
        let this_program = std::env::current_exe().unwrap();
        let module = module_path!().split_once("::").unwrap().1;
        let this_test = format!("{module}::a_bundle_sets_where_its_libraries_look");
        for bundled in [true, false] {
            let folder = std::env::temp_dir().join(format!(
                "photon-runtime-places-{}-{bundled}",
                std::process::id()
            ));
            let _ = std::fs::remove_dir_all(&folder);
            let contents = folder.join("Made up.app/Contents");
            for made in ["MacOS", "Home"] {
                std::fs::create_dir_all(contents.join(made)).unwrap();
            }
            if bundled {
                std::fs::create_dir_all(contents.join("PlugIns/gstreamer")).unwrap();
            }
            let contents = contents.canonicalize().unwrap();
            let program = contents.join("MacOS/program");
            if std::fs::hard_link(&this_program, &program).is_err() {
                std::fs::copy(&this_program, &program).unwrap();
            }
            let ran = std::process::Command::new(&program)
                .args(["--exact", this_test.as_str(), "--nocapture"])
                .envs(variables().map(|variable| (variable, EXPORTED)))
                .env("HOME", contents.join("Home"))
                .env(
                    CONTENTS,
                    if bundled {
                        contents.as_os_str()
                    } else {
                        "".as_ref()
                    },
                )
                .output();
            let _ = std::fs::remove_dir_all(&folder);
            let ran = ran.unwrap();
            let said = String::from_utf8_lossy(&ran.stdout);
            assert!(
                ran.status.success() && said.contains("1 passed"),
                "bundled: {bundled}: {said}{}",
                String::from_utf8_lossy(&ran.stderr)
            );
        }
    }

    #[test]
    fn row_copy_removes_padding() {
        let source = [1, 2, 3, 9, 4, 5, 6, 9];
        assert_eq!(copy_rows(&source, 4, 3, 2).unwrap(), [1, 2, 3, 4, 5, 6]);
    }

    #[test]
    fn row_copy_rejects_short_plane() {
        assert!(copy_rows(&[0; 5], 4, 3, 2).is_err());
    }

    #[test]
    fn colorimetry_comes_from_the_caps_not_from_an_assumption() {
        initialize_gstreamer().unwrap();

        let sdr = str::parse::<gst::Caps>(
            "video/x-raw,format=NV12,width=1920,height=1080,framerate=60/1,colorimetry=bt709",
        )
        .unwrap();
        let sdr = colorimetry_from_info(&gst_video::VideoInfo::from_caps(&sdr).unwrap());
        assert_eq!(sdr.matrix, ColorMatrix::Bt709);
        assert_eq!(sdr.range, ColorRange::Limited);
        assert_eq!(sdr.bit_depth, 8);
        assert!(!sdr.is_hdr());

        let sd = str::parse::<gst::Caps>(
            "video/x-raw,format=NV12,width=720,height=480,framerate=30/1,colorimetry=bt601",
        )
        .unwrap();
        let sd = colorimetry_from_info(&gst_video::VideoInfo::from_caps(&sd).unwrap());
        assert_eq!(
            sd.matrix,
            ColorMatrix::Bt601,
            "BT.601 content must not be converted with the BT.709 matrix"
        );

        let hdr = str::parse::<gst::Caps>(
            "video/x-raw,format=P010_10LE,width=3840,height=2160,framerate=60/1,\
             colorimetry=bt2100-pq",
        )
        .unwrap();
        let hdr = colorimetry_from_info(&gst_video::VideoInfo::from_caps(&hdr).unwrap());
        assert_eq!(hdr.matrix, ColorMatrix::Bt2020);
        assert_eq!(hdr.bit_depth, 10);
        assert!(hdr.is_hdr(), "a PQ transfer must be reported as HDR");
    }

    #[test]
    fn pacer_reports_the_overwrite_that_drops_a_frame() {
        // The pacer slot is one of three latest-wins stages, and it was the one that dropped
        // frames without anyone counting them (MED-16).
        let pacer = PresentPacer::default();
        let frame = || {
            PresentFrame::from_pixels(FramePixels::Nv12 {
                width: 2,
                height: 2,
                y: vec![0; 4],
                uv: vec![128; 2],
            })
        };
        assert!(
            !pacer.push(frame()),
            "the first push into an empty slot drops nothing"
        );
        assert!(
            pacer.push(frame()),
            "a push over an unpresented frame is a stale-frame drop and must say so"
        );
    }

    #[test]
    fn a_zero_presented_time_is_a_skip_only_on_a_layer_that_reports_scanout() {
        // #330: a layer that never reports a real `presentedTime` is not skipping every drawable.
        assert!(!is_skipped_drawable(0.0, false));
        assert!(is_skipped_drawable(0.0, true));
        assert!(!is_skipped_drawable(12.5, true));
    }

    fn tiny_frame(decoded_at: Instant) -> PresentFrame {
        let mut frame = PresentFrame::from_pixels(FramePixels::Nv12 {
            width: 2,
            height: 2,
            y: vec![0; 4],
            uv: vec![128; 2],
        });
        frame.timings.decoded_at = decoded_at;
        frame
    }

    #[test]
    fn paced_pacer_queues_a_burst_instead_of_dropping_it() {
        // #330: two frames landing between two display ticks are both shown, one per tick.
        let pacer = PresentPacer::default();
        pacer.set_paced(true);
        assert!(pacer.is_paced());
        let now = Instant::now();
        assert!(!pacer.push(tiny_frame(now)));
        assert!(
            !pacer.push(tiny_frame(now)),
            "a second frame before the tick waits its turn; it is not a drop"
        );
        assert!(
            pacer.push(tiny_frame(now)),
            "past the paced depth the oldest is discarded, and that is a drop"
        );
        // Unpacing trims the backlog to the newest frame, and counts what it trimmed.
        pacer.set_paced(false);
        let (lock, _) = &*pacer.mailbox;
        let mut slot = lock.lock().unwrap();
        assert_eq!(slot.schedule.depth(), 1);
        assert_eq!(slot.schedule.take_discarded(), 1);
    }

    /// The guard's probe is on a pad of the parser and must not keep it.
    #[test]
    fn the_av1_guard_does_not_keep_the_parser() {
        initialize_gstreamer().unwrap();
        let (fatal_tx, _fatal_rx) = mpsc::unbounded_channel();
        let parser = gst::ElementFactory::make("identity").build().unwrap();
        guard_av1_codec_data(&parser.static_pad("src").unwrap(), &fatal_tx).unwrap();
        let left = parser.downgrade();
        drop(parser);
        assert!(left.upgrade().is_none());
    }

    /// Whether VideoToolbox can encode in this process: one frame through `vtenc_h264`. The
    /// encoder is the zero-copy test's scaffolding, not the code under test, so a machine where it
    /// cannot run (a sandboxed process cannot reach the VideoToolbox services, #331) skips that
    /// test rather than failing it. A working encoder with a failing decoder still fails it.
    fn video_toolbox_encodes() -> bool {
        let Ok(pipeline) = gst::parse::launch(
            "videotestsrc num-buffers=1 ! video/x-raw,width=640,height=480,format=NV12 \
             ! vtenc_h264 realtime=true ! appsink name=sink sync=false",
        ) else {
            return false;
        };
        let Ok(pipeline) = pipeline.downcast::<gst::Pipeline>() else {
            return false;
        };
        let Some(sink) = pipeline
            .by_name("sink")
            .and_then(|sink| sink.downcast::<gst_app::AppSink>().ok())
        else {
            return false;
        };
        let encoded = pipeline.set_state(gst::State::Playing).is_ok() && sink.pull_sample().is_ok();
        let _ = pipeline.set_state(gst::State::Null);
        encoded
    }

    /// The zero-copy gate, exercised against a real VideoToolbox decoder.
    ///
    /// Everything else about the native path is an assertion about a struct layout the
    /// `applemedia` plugin does not publish. This runs an actual hardware encode → decode round
    /// trip and requires that the production extraction recovers an IOSurface-backed
    /// `CVPixelBuffer` — the whole basis of the spec's "no full-frame CPU map/readback/upload"
    /// claim. If a future GStreamer changes `GstCoreVideoMeta`, this fails here rather than
    /// silently reverting the shipped client to the CPU-copy path.
    ///
    /// No display and no network: `videotestsrc` through `vtenc_h264` and back through the same
    /// `vtdec_hw` and capsfilter the live branch builds.
    #[test]
    fn video_toolbox_output_reaches_the_seam_as_a_zero_copy_surface() {
        // `PHOTON_REQUIRE_VT=1`: a machine that must exercise the real decoder fails rather
        // than skips.
        let required = std::env::var("PHOTON_REQUIRE_VT").is_ok_and(|value| value == "1");
        if skip_without_hardware_decode(
            "video_toolbox_output_reaches_the_seam_as_a_zero_copy_surface",
        ) {
            assert!(
                !required,
                "PHOTON_REQUIRE_VT=1: no hardware H.264 decode here"
            );
            return;
        }
        initialize_gstreamer().unwrap();
        if !video_toolbox_encodes() {
            assert!(
                !required,
                "PHOTON_REQUIRE_VT=1: VideoToolbox cannot encode in this process (sandboxed?)"
            );
            crate::log_line!(
                "SKIP video_toolbox_output_reaches_the_seam_as_a_zero_copy_surface: VideoToolbox \
                 reports hardware decode but cannot encode the test stream in this process. A \
                 sandboxed process (macOS Seatbelt, as agent tool runs use) cannot reach the \
                 VideoToolbox services, so neither vtenc nor vtdec negotiates (#331); run the \
                 test unsandboxed. The decode path is not exercised here."
            );
            return;
        }

        let pipeline = gst::parse::launch(
            "videotestsrc num-buffers=4 ! video/x-raw,width=640,height=480,format=NV12 \
             ! vtenc_h264 realtime=true ! h264parse ! vtdec_hw name=dec ! capsfilter name=caps \
             ! appsink name=sink sync=false",
        )
        .expect("VideoToolbox round-trip pipeline builds")
        .downcast::<gst::Pipeline>()
        .expect("parse_launch produced a pipeline");

        // Use the *production* caps, so this also proves the capsfilter the live branch installs
        // negotiates with the real decoder.
        pipeline
            .by_name("caps")
            .expect("capsfilter is in the pipeline")
            .set_property("caps", decoded_video_caps());

        let sink = pipeline
            .by_name("sink")
            .expect("appsink is in the pipeline")
            .downcast::<gst_app::AppSink>()
            .expect("sink is an appsink");

        pipeline.set_state(gst::State::Playing).unwrap();
        let Ok(sample) = sink.pull_sample() else {
            let error = pipeline.bus().and_then(|bus| {
                bus.timed_pop_filtered(gst::ClockTime::from_seconds(1), &[gst::MessageType::Error])
            });
            let (source, message) = match error.as_ref().map(|message| message.view()) {
                Some(gst::MessageView::Error(error)) => (
                    error.src().map(|src| src.name().to_string()),
                    format!("{} ({:?})", error.error(), error.debug()),
                ),
                _ => (None, "no error on the bus".to_owned()),
            };
            pipeline.set_state(gst::State::Null).unwrap();
            panic!("no decoded sample: {source:?}: {message}");
        };
        let info = decoded_video_info(&sample).expect("decoded sample carries caps");

        let surface = frame_surface_from_sample(&sample, &info, true)
            .expect("the decoded sample reaches the presentation seam");
        assert!(
            surface.is_zero_copy(),
            "vtdec_hw output must reach the seam as a CVPixelBuffer, not as CPU planes; \
             got {surface:?}"
        );
        let FrameSurface::CvPixelBuffer(native) = &surface else {
            unreachable!("checked by is_zero_copy above");
        };
        assert_eq!(native.dims(), (info.width(), info.height()));
        // '420v' — 8-bit bi-planar 4:2:0 video range, the format the Y/UV texture binding assumes.
        assert_eq!(
            native.pixel_format(),
            u32::from_be_bytes(*b"420v"),
            "unexpected CVPixelBuffer format"
        );
        assert!(
            crate::media_shared::metal_render::is_io_surface_backed(native.buffer()),
            "a pixel buffer with no IOSurface cannot be aliased into a Metal texture for free"
        );

        // The same sample must still be convertible the software way, so the counted fallback is
        // real rather than aspirational.
        let fallback = frame_surface_from_sample(&sample, &info, false)
            .expect("the software fallback still works");
        assert!(!fallback.is_zero_copy());

        pipeline.set_state(gst::State::Null).unwrap();
    }
    /// The caps `av1parse` actually produces on the wire are refused, because they are the caps
    /// that crash `vtdec_hw`.
    ///
    /// Copied verbatim from a gpu-test run's `gst_av1_parse_update_src_caps` line, resolution and
    /// all: they carry profile, level, tier, chroma format and bit depth, and look entirely
    /// complete. The one absent field is `codec_data`, and VideoToolbox null-dereferences on it.
    #[test]
    fn av1_caps_without_the_av1c_record_are_refused() {
        use std::str::FromStr;
        initialize_gstreamer().expect("gstreamer must initialise");
        let observed = gst::Caps::from_str(
            "video/x-av1, parsed=(boolean)true, stream-format=(string)obu-stream, \
             alignment=(string)tu, width=(int)1920, height=(int)1080, \
             chroma-format=(string)4:2:0, bit-depth-luma=(uint)8, bit-depth-chroma=(uint)8, \
             profile=(string)main, level=(string)4.1, tier=(string)main",
        )
        .expect("the observed caps must parse");
        assert!(
            !av1_caps_carry_codec_data(&observed),
            "these are the caps the rig produced; refusing them is the whole guard"
        );

        // The same caps with the record VideoToolbox needs. Nothing else about them changes, so
        // the guard cannot be passing for some other reason.
        let with_record = gst::Caps::from_str(
            "video/x-av1, parsed=(boolean)true, stream-format=(string)obu-stream, \
             alignment=(string)tu, width=(int)1920, height=(int)1080, \
             codec_data=(buffer)810c000a0f0000006cbfbf3706",
        )
        .expect("the caps with codec_data must parse");
        assert!(
            av1_caps_carry_codec_data(&with_record),
            "a stream that does carry av1C must reach the decoder"
        );
    }

    /// AV1 is advertised only where both halves hold, and the stock case is asserted outright.
    ///
    /// A plain `cargo test` loads the system plugin, so on any machine that has not staged the
    /// patched build this runs the branch that matters: hardware support alone must not be
    /// enough. That is falsifiable — delete the `patched_applemedia_available()` term from
    /// `av1_decode_available` and this fails here, on this M4 Pro, where the hardware says yes
    /// and the plugin would crash.
    #[test]
    fn av1_is_not_advertised_without_a_decoder_that_survives_it() {
        let hardware = hardware_decode_supported(*b"av01");
        let patched = patched_applemedia_available();
        crate::log_line!(
            "photon-gstreamer: AV1 hardware={hardware} patched-applemedia={patched} \
             advertised={}",
            av1_decode_available()
        );

        assert_eq!(
            av1_decode_available(),
            hardware && patched,
            "AV1 is advertised only when the silicon decodes it AND the plugin will not crash"
        );

        if !patched {
            assert!(
                !av1_decode_available(),
                "a stock applemedia must never advertise AV1, whatever the silicon supports"
            );
        }
        if !hardware {
            assert!(
                !av1_decode_available(),
                "no hardware AV1 decode means no AV1, whatever plugin is loaded"
            );
        }
    }

    /// The marker the engine looks for is the one the patch actually writes.
    ///
    /// These live in different languages in different files: a Rust `const` here, a C string
    /// literal in a patch that is applied to a tarball at build time. Nothing but this test
    /// connects them, and if they drift the failure is silent and bad — the engine decides the
    /// plugin is stock, refuses AV1, and no test notices.
    #[test]
    fn the_patched_plugin_marker_matches_the_patch_that_writes_it() {
        let patch = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(
            "../third_party/patches/gst-plugins-bad/0003-vtdec-mark-photon-patched-build.patch",
        );
        let text = std::fs::read_to_string(&patch)
            .unwrap_or_else(|error| panic!("cannot read {}: {error}", patch.display()));

        let occurrences = text
            .lines()
            .filter(|line| line.starts_with('+') && line.contains(PATCHED_APPLEMEDIA_MARKER))
            .count();
        assert_eq!(
            occurrences, 2,
            "the patch must add the marker to both the base element and the hardware-only \
             subclass, which overrides the metadata; found {occurrences} added line(s) \
             containing {PATCHED_APPLEMEDIA_MARKER:?}"
        );
    }

    /// Report which codecs this machine decodes in hardware, so a codec-coverage run can say
    /// what the host it ran on was actually capable of instead of inferring it from a chip name.
    ///
    /// Always passes — it is evidence, not a gate. Read it with `-- --nocapture`.
    #[test]
    fn hardware_decode_support_is_reported() {
        for (label, codec) in [("H.264", *b"avc1"), ("HEVC", *b"hvc1"), ("AV1", *b"av01")] {
            crate::log_line!(
                "photon-gstreamer: VTIsHardwareDecodeSupported({label}) = {}",
                hardware_decode_supported(codec)
            );
        }
    }

    // The freeze detector and the scanout latch, which only Apple's present worker feeds:
    // `gtk4paintablesink` has no presented-frame callback, so the scanout series does not
    // exist on Linux and `record_scanout_interval` is `cfg(any(target_os = "macos", target_os = "ios", target_os = "tvos"))`. Caught by
    // running the neutral module in the CI container rather than by reading it (#140).
    /// Review item 11: the freeze rule's mean must follow the *current* cadence. Quasar's ABR
    /// governor drops the source frame rate mid-session, and a lifetime mean straddling the step
    /// sits between the two rates — so ordinary frames at the new rate look like deviations and
    /// real stalls at the new rate stop being counted.
    #[test]
    fn freeze_detection_follows_an_abr_frame_rate_change() {
        let health = PresentHealth::default();
        // Two seconds at 60 fps.
        for _ in 0..120 {
            health.record_scanout_interval(16.7);
        }
        assert_eq!(
            health.drain().freezes,
            0,
            "a steady cadence is not a freeze"
        );

        // ABR steps the source to 30 fps. Every interval doubles, but the stream is healthy.
        for _ in 0..240 {
            health.record_scanout_interval(33.3);
        }
        let after_step = health.drain();
        assert!(
            after_step.freezes <= 1,
            "a frame rate step is not a run of freezes: {} counted",
            after_step.freezes
        );

        // A real stall at the *new* cadence must still be caught. Against a lifetime mean pulled
        // down by the 60 fps history this would sit under the threshold.
        health.record_scanout_interval(220.0);
        assert_eq!(
            health.drain().freezes,
            1,
            "a stall at the current frame rate must count"
        );
    }
    /// A run of stalls must keep counting: if a freeze were folded into the mean it would raise
    /// the bar for the next one until the stalls stopped registering.
    #[test]
    fn a_run_of_stalls_keeps_counting() {
        let health = PresentHealth::default();
        for _ in 0..60 {
            health.record_scanout_interval(16.7);
        }
        health.drain();
        for _ in 0..5 {
            health.record_scanout_interval(400.0);
        }
        assert_eq!(health.drain().freezes, 5);
    }
    /// Before the mean is representative, nothing is a freeze — the first intervals of a session
    /// are startup, not stalls.
    #[test]
    fn startup_intervals_are_not_freezes() {
        let health = PresentHealth::default();
        health.record_scanout_interval(500.0);
        health.record_scanout_interval(16.7);
        assert_eq!(health.drain().freezes, 0);
    }
    /// The fallback is exactly that. The first scanout latches the real series and submit
    /// intervals stop counting, so a display that is presenting is never adapted on the cadence
    /// of work merely submitted to it.
    #[test]
    fn scanout_latches_the_series_and_supersedes_submit_intervals() {
        let health = PresentHealth::default();
        for _ in 0..30 {
            health.record_submit_interval(16.7);
        }
        assert_eq!(health.series(), PresentSeries::SubmitFallback);

        health.record_scanout_interval(16.7);
        assert_eq!(health.series(), PresentSeries::Scanout);
        // The switch discards the fallback window: mixing two cadences into one sigma would make
        // the controller adapt on an artefact of the switch itself.
        for _ in 0..40 {
            health.record_submit_interval(400.0);
        }
        let sample = health.drain();
        assert_eq!(
            sample.freezes, 0,
            "submit intervals must not register once a display is reporting"
        );
        assert_eq!(
            sample.present_sigma_ms, None,
            "one scanout interval is not a window; the fallback samples were discarded"
        );
        assert_eq!(health.series(), PresentSeries::Scanout);
    }

    /// The runtime-rebind half of the surface-attach-race fix (accreleus/photon#193's follow-up):
    /// a present worker started against one sink keeps presenting into it — right up until
    /// `PresentPacer::rebind_surface` swaps it for another, after which every later frame reaches
    /// the *new* sink and the old one sees nothing more. Exercised with two fake, GPU-free sinks
    /// rather than a real `CaMetalLayerSink`, because what this proves is the worker's own
    /// swap-in-place mechanics (`WorkerStep::Rebind`), not Metal/CoreVideo — those are `NullMetalSink`
    /// vs. `CaMetalLayerSink` in the real engine, and either concrete type would exercise the same
    /// path here.
    #[test]
    fn rebind_surface_moves_subsequent_frames_to_the_new_sink_without_a_teardown() {
        struct CountingSink {
            uploads: Arc<AtomicU64>,
        }
        impl PresentSink for CountingSink {
            fn upload(&mut self, _frame: &PresentFrame) -> Result<PresentOutcome, MediaError> {
                self.uploads.fetch_add(1, Ordering::SeqCst);
                Ok(PresentOutcome::SKIPPED)
            }
        }

        struct NoopObserver;
        impl SessionObserver for NoopObserver {
            fn on_conn_event(&self, _event: ConnEvent) {}
            fn on_ended(&self, _report: Option<crate::media_shared::latency::LatencyReport>) {}
        }

        fn fake_frame() -> PresentFrame {
            PresentFrame {
                surface: FrameSurface::Pixels(FramePixels::Nv12 {
                    width: 2,
                    height: 2,
                    y: vec![0; 4],
                    uv: vec![0; 2],
                }),
                colorimetry: FrameColorimetry::default(),
                timings: FrameTimings::default(),
            }
        }

        /// Poll rather than a flat sleep: the worker thread is real, but nothing here is timing-
        /// sensitive beyond "has it gotten to this frame yet" — a short bound keeps a stalled
        /// worker a fast, clear test failure instead of a silent false pass.
        fn wait_for(counter: &AtomicU64, expected: u64) {
            let deadline = Instant::now() + Duration::from_secs(2);
            while counter.load(Ordering::SeqCst) < expected {
                assert!(
                    Instant::now() < deadline,
                    "present worker never reached {expected} upload(s) on this sink \
                     (stuck at {})",
                    counter.load(Ordering::SeqCst)
                );
                std::thread::sleep(Duration::from_millis(5));
            }
        }

        let first_uploads = Arc::new(AtomicU64::new(0));
        let second_uploads = Arc::new(AtomicU64::new(0));
        let (fatal_tx, _fatal_rx) = mpsc::unbounded_channel();
        let path = spawn_present_path(PresentPathArgs {
            sink: CountingSink {
                uploads: first_uploads.clone(),
            },
            latency: Arc::new(Mutex::new(LatencyInstrument::new())),
            first_frame: Arc::new(AtomicBool::new(false)),
            observer: Arc::new(NoopObserver),
            telemetry: None,
            fatal_tx,
            recovery: RecoveryState::new(crate::media_candidate::CandidateConfig::default()),
            present_health: PresentHealth::default(),
        })
        .expect("present worker spawns over a fake sink");

        path.pacer.push(fake_frame());
        wait_for(&first_uploads, 1);

        path.pacer.rebind_surface(Box::new(CountingSink {
            uploads: second_uploads.clone(),
        }));
        // The rebind itself presents nothing; only prove it landed once a frame after it does.
        path.pacer.push(fake_frame());
        wait_for(&second_uploads, 1);

        assert_eq!(
            first_uploads.load(Ordering::SeqCst),
            1,
            "the sink present before the rebind must not see the frame that arrived after it"
        );

        path.pacer.stop();
        if let Some(worker) = path.worker {
            worker
                .join()
                .expect("present worker exits cleanly after stop");
        }
    }

    /// The `worker_reports_scanout` half of the rebind fix (coordinator review on #196): a stale
    /// answer captured from the *pre-rebind* sink would let the first frame presented through a
    /// newly-rebound, scanout-reporting sink publish its first-frame measurement immediately on
    /// the submit clock (the `if !worker_reports_scanout` branch) — which also consumes the
    /// one-shot `first_frame` latch, so the real scanout reading that arrives moments later for
    /// that same frame is permanently discarded (`SessionObserver::on_first_frame_measured`'s own
    /// doc: "the real scanout reading arriving milliseconds later would find the metric already
    /// taken"). Proven here by rebinding *before* any frame is ever presented — the exact ordering
    /// the surface-attach-race fix produces when the shell's real surface arrives before decode
    /// has ever handed the present worker a first frame, so the latch is still open at rebind time
    /// — onto a sink that reports scanout, then checking the submit-clock publish never fires for
    /// the next frame. `on_first_frame_measured` is the one call site that publish would reach, so
    /// "it was never called" is the direct, complete assertion; the scanout-clock publish itself
    /// happens asynchronously through `CAMetalDrawable`'s real presented-time callback, not
    /// through this present-worker code path, so there is nothing further to assert at this layer.
    #[test]
    fn rebind_to_a_scanout_reporting_sink_defers_the_first_frame_measurement_to_scanout() {
        struct FakeSink {
            uploads: Arc<AtomicU64>,
            reports_scanout: bool,
        }
        impl PresentSink for FakeSink {
            fn upload(&mut self, _frame: &PresentFrame) -> Result<PresentOutcome, MediaError> {
                self.uploads.fetch_add(1, Ordering::SeqCst);
                // Deliberately *not* `PresentOutcome::SKIPPED`: the worker's first-frame
                // publish/`worker_reports_scanout` check this test exercises lives entirely
                // inside the non-skipped `Ok(outcome)` arm (`outcome.skipped == false` takes a
                // different, earlier-returning arm that never reaches it) — `SKIPPED` here would
                // make the assertion below vacuously true regardless of the fix.
                Ok(PresentOutcome::ZERO_COPY)
            }
            fn reports_scanout(&self) -> bool {
                self.reports_scanout
            }
        }

        #[derive(Default)]
        struct CountingObserver {
            first_frame_measured_calls: AtomicU64,
        }
        impl SessionObserver for CountingObserver {
            fn on_conn_event(&self, _event: ConnEvent) {}
            fn on_ended(&self, _report: Option<crate::media_shared::latency::LatencyReport>) {}
            fn on_first_frame_measured(
                &self,
                _first_frame_ms: u64,
                _clock: crate::media_shared::latency::FirstFrameClock,
            ) {
                self.first_frame_measured_calls
                    .fetch_add(1, Ordering::SeqCst);
            }
        }

        fn fake_frame() -> PresentFrame {
            PresentFrame {
                surface: FrameSurface::Pixels(FramePixels::Nv12 {
                    width: 2,
                    height: 2,
                    y: vec![0; 4],
                    uv: vec![0; 2],
                }),
                colorimetry: FrameColorimetry::default(),
                timings: FrameTimings::default(),
            }
        }

        fn wait_for(counter: &AtomicU64, expected: u64) {
            let deadline = Instant::now() + Duration::from_secs(2);
            while counter.load(Ordering::SeqCst) < expected {
                assert!(
                    Instant::now() < deadline,
                    "present worker never reached {expected} upload(s) (stuck at {})",
                    counter.load(Ordering::SeqCst)
                );
                std::thread::sleep(Duration::from_millis(5));
            }
        }

        let initial_uploads = Arc::new(AtomicU64::new(0));
        let rebound_uploads = Arc::new(AtomicU64::new(0));
        let observer = Arc::new(CountingObserver::default());
        let (fatal_tx, _fatal_rx) = mpsc::unbounded_channel();
        let path = spawn_present_path(PresentPathArgs {
            // Starts headless-shaped, like `NullMetalSink`: `reports_scanout() == false`.
            sink: FakeSink {
                uploads: initial_uploads,
                reports_scanout: false,
            },
            latency: Arc::new(Mutex::new(LatencyInstrument::new())),
            first_frame: Arc::new(AtomicBool::new(false)),
            observer: observer.clone(),
            telemetry: None,
            fatal_tx,
            recovery: RecoveryState::new(crate::media_candidate::CandidateConfig::default()),
            present_health: PresentHealth::default(),
        })
        .expect("present worker spawns over a fake sink");

        // Rebind before any frame is presented, onto a sink that will report scanout.
        path.pacer.rebind_surface(Box::new(FakeSink {
            uploads: rebound_uploads.clone(),
            reports_scanout: true,
        }));

        path.pacer.push(fake_frame());
        // Confirm the worker actually reached this frame before asserting anything about how it
        // was published — an early, untimed assertion would pass just as easily on a worker that
        // never got there at all.
        wait_for(&rebound_uploads, 1);

        assert_eq!(
            observer.first_frame_measured_calls.load(Ordering::SeqCst),
            0,
            "a first frame presented through a post-rebind, scanout-reporting sink must not \
             publish an immediate submit-clock measurement — that would permanently discard the \
             real scanout reading arriving moments later for the same frame"
        );

        path.pacer.stop();
        if let Some(worker) = path.worker {
            worker
                .join()
                .expect("present worker exits cleanly after stop");
        }
    }
}
