//! Linux platform adapter for the shared GStreamer media engine (NCR-08).
//!
//! The engine in [`super`] is the same code the macOS build runs: one signaling driver, one
//! playout controller, one NACK/FEC transceiver configuration, one audio branch shape, one
//! microphone branch, one recovery ladder, one stats poll. This module answers only the questions
//! Linux answers differently:
//!
//! * **Decode.** NVIDIA through `nvcodec` (`nvh264dec` / `nvh265dec` / `nvav1dec`), AMD and Intel
//!   through `va` (`vah264dec` / `vah265dec` / `vaav1dec`), chosen by the present tail: the GTK
//!   shell's paintable takes NVIDIA first, the GPUI shell's dmabuf subsurface takes only VA, on the
//!   compositor's GPU when one matches ([`choose_decoder_with`]). If no decoder fits the tail
//!   for the negotiated codec, the branch **fails loudly** and names what it looked for. It never
//!   falls back to `avdec_*`: a certified profile decoded in software is a different product, and
//!   silently shipping it would make every latency number in the evidence record meaningless.
//! * **Present.** One of two tails, chosen per session by the surface the shell attached:
//!   - the GPUI shell's Wayland subsurface ([`crate::media_candidate::WaylandSurfaceTarget`], a
//!     `NativeSurfaceKind::Wayland` whose handle resolves): the decoder's own dmabufs, attached
//!     through `zwp_linux_dmabuf_v1` on GStreamer's streaming thread
//!     ([`super::wayland_present`]), with `wp_presentation` feedback as the scanout series. Zero
//!     copies, and a decoder format the compositor does not take fails the session by name;
//!   - otherwise (the GTK shell, or `Headless`) `gtk4paintablesink`, which imports
//!     `memory:DMABuf` or `memory:GLMemory` buffers straight into a `GdkPaintable`. A frame that
//!     arrives in system memory instead is counted as a full-frame CPU copy, because that is
//!     exactly what the sink then has to do with it. The element is required only by this tail.
//! * **Audio.** PipeWire where it is present, PulseAudio otherwise, for both the host→client sink
//!   and the client→host microphone source.
//!
//! ## How the GTK shell gets the picture
//!
//! (The GPUI shell's picture needs nothing of this: the engine presents into the surface it was
//! given.) Photon's core does not depend on GTK. What it publishes is the **sink element**
//! ([`set_video_sink_observer`], [`video_sink`]); the shell reads the sink's `paintable` property
//! itself, on the GTK main thread, and hands the result to a `gtk::Picture`.
//!
//! The element rather than the paintable, because a `GdkPaintable` is a plain `GObject` and
//! glib-rs correctly marks those `!Send`: handing one to a callback that runs on the GStreamer
//! streaming thread would be asking the shell to move a GTK object between threads, which is the
//! one thing GTK does not allow. `gst::Element` *is* `Send + Sync` — GStreamer objects are
//! thread-safe by construction — so the element crosses safely and the paintable is only ever
//! touched where it may be. Decoded frames never cross this boundary at all.

use crate::timing::Instant;
use std::sync::atomic::AtomicU64;
use std::sync::{Arc, Mutex, OnceLock};

use super::*;

use crate::delay_budget::AudioDepths;
use crate::media_candidate::WaylandSurfaceTarget;

pub use super::wayland_present::{play_local_file, LocalPlayback};

/// Element factories every Linux session needs, whatever the negotiated codec is.
///
/// The decoders are deliberately absent: which one exists depends on the GPU, and
/// [`make_video_decoder`] reports a missing decoder with a message that names the alternatives,
/// which a flat "required element unavailable" cannot.
/// The transport core plus the H.264 baseline: without these there is no session at all.
///
/// Deliberately *not* every codec's depayloader and parser. H.265 and AV1 are carried in
/// [`CODEC_ELEMENTS`] and gated through the capability report instead, because refusing to
/// initialize over a missing AV1 depayloader means a distro without `gst-plugins-rs` cannot play
/// H.264 either — which is a product bug, not a packaging detail. A codec whose elements are
/// absent is reported unsupported, the server never offers it, and the launch ladder skips it.
///
/// H.264 stays here because it is the baseline every Quasar profile falls back to: a client that
/// cannot decode it has nothing to negotiate, and saying so at init is more useful than
/// discovering it one failed launch later.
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
];

/// The GTK shell's sink: required only when a session takes that tail ([`start_session`]), so
/// the GPUI shell runs on a machine without the GTK4 GStreamer plugin.
const PAINTABLE_SINK: &str = "gtk4paintablesink";

/// Which present tail the current session took (one engine runs at a time): what the labels
/// below describe.
static WAYLAND_TAIL_ACTIVE: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

fn wayland_tail_active() -> bool {
    WAYLAND_TAIL_ACTIVE.load(Ordering::Relaxed)
}

/// The depayloader and parser each *optional* codec needs, beyond the baseline.
///
/// `rtpav1depay` ships in `gst-plugins-rs`, which several distributions do not package at all —
/// Fedora among them. Requiring it at init made every one of those distributions unable to run
/// the client.
const CODEC_ELEMENTS: [(VideoCodec, &[&str]); 2] = [
    (VideoCodec::H265, &["rtph265depay", "h265parse"]),
    (VideoCodec::Av1, &["rtpav1depay", "av1parse"]),
];

/// Which of `codec`'s elements are absent, according to `present`.
///
/// The predicate is injected so the decision can be tested without uninstalling a plugin: the
/// interesting case is "this element is missing", and there is no way to produce it on a machine
/// that has it.
pub(crate) fn missing_codec_elements_with(
    codec: VideoCodec,
    present: impl Fn(&str) -> bool,
) -> Vec<&'static str> {
    CODEC_ELEMENTS
        .iter()
        .find(|(candidate, _)| *candidate == codec)
        .map(|(_, elements)| {
            elements
                .iter()
                .copied()
                .filter(|element| !present(element))
                .collect()
        })
        .unwrap_or_default()
}

/// Which of `codec`'s elements are absent from this GStreamer registry.
pub(crate) fn missing_codec_elements(codec: VideoCodec) -> Vec<&'static str> {
    missing_codec_elements_with(codec, |element| {
        gst::ElementFactory::find(element).is_some()
    })
}

/// Every optional codec this build cannot carry, with the elements it is missing.
///
/// Reported once at init as a diagnostic rather than a failure, so a log says *why* a codec never
/// appears in the capability report.
pub(crate) fn unsupported_codec_report() -> Vec<(VideoCodec, Vec<&'static str>)> {
    CODEC_ELEMENTS
        .iter()
        .filter_map(|(codec, _)| {
            let missing = missing_codec_elements(*codec);
            (!missing.is_empty()).then_some((*codec, missing))
        })
        .collect()
}

/// Human-readable name of the current session's presentation tail, for the branch-attached log
/// line.
pub(crate) fn present_tail_label() -> &'static str {
    if wayland_tail_active() {
        "wl_subsurface (zwp_linux_dmabuf_v1)"
    } else {
        PAINTABLE_SINK
    }
}

/// The decode/present/audio summary the engine prints once at startup, read from the runtime that
/// actually loaded rather than restated as a literal.
pub(crate) fn runtime_summary() -> String {
    format!(
        "decoder={}(hardware-only) present=wl_subsurface-dmabuf|gtk4paintablesink({}) audio=opus/{}",
        preferred_decoder(VideoCodec::H264).unwrap_or("none"),
        if gst::ElementFactory::find(PAINTABLE_SINK).is_some() {
            "installed"
        } else {
            "absent"
        },
        audio_sink_factory().unwrap_or("none"),
    )
}

// --- decode ----------------------------------------------------------------------------------

/// Where the scanout cadence series is read from, for the playout-health diagnostic.
///
/// `gtk4paintablesink` reports no presented-frame callback of its own, so the reading comes from
/// the widget the shell draws the paintable into: `GdkFrameTimings::presentation_time` is the
/// compositor's own answer to "when was this on the glass", which is what
/// `CAMetalDrawable.presentedTime` is on Apple. See [`record_frame_presentation`].
///
/// A compositor that reports no presentation time leaves the series empty and the submit fallback
/// live, and the diagnostic then says `submit-fallback` — this string names where the series would
/// have come from, not a claim that one exists.
///
/// The Wayland tail reads it from `wp_presentation_feedback.presented` on its own subsurface,
/// the compositor's answer for the commit that carried each frame.
pub(crate) fn scanout_series_source() -> &'static str {
    if wayland_tail_active() {
        "wp_presentation_feedback.presented on the video subsurface; compositor-reported scanout"
    } else {
        "GdkFrameTimings.presentation_time; compositor-reported scanout"
    }
}

/// The route a frame takes when it costs no full-frame CPU pass, for the teardown diagnostic.
pub(crate) fn zero_copy_path() -> &'static str {
    if wayland_tail_active() {
        "decoder dmabuf -> zwp_linux_dmabuf_v1 wl_buffer on the shell's subsurface"
    } else {
        "decoder surface -> gtk4paintablesink import (DMABuf/GL)"
    }
}

/// Whether this platform can decode `codec` at all.
///
/// `Some(reason)` when no hardware decoder resolved. This client refuses to decode a certified
/// profile in software, so that is not "the branch failed to build" — it is a device that cannot
/// play this codec, and reporting it as such lets policy say so instead of offering a retry that
/// will fail identically every time.
pub(crate) fn decode_unsupported(codec: VideoCodec) -> Option<String> {
    session_decoder(codec).err()
}

/// What the audio branch renders to, for the branch-attached log line.
pub(crate) const AUDIO_SINK_LABEL: &str = "PulseAudio/PipeWire";

/// Caps the parser must produce for this platform's decoders.
///
/// `None` for every codec. The AV1 realignment the Apple adapter applies exists because
/// VideoToolbox wants whole temporal units; `nvav1dec` and `vaav1dec` take what `av1parse`
/// produces, so constraining the caps here would only narrow a negotiation that already works.
pub(crate) fn parser_output_caps(_codec: VideoCodec) -> Option<gst::Caps> {
    None
}

/// Nothing to refuse. The `av1C` guard on Apple exists because `vtdec_hw` dereferences a null
/// `CMFormatDescription` without one and takes the process with it. `nvav1dec` has no equivalent
/// requirement, so refusing here would reject a stream this platform plays.
pub(crate) fn guard_decoder_input(
    _codec: VideoCodec,
    _parser_src: &gst::Pad,
    _fatal_tx: &mpsc::UnboundedSender<FatalReason>,
) -> anyhow::Result<()> {
    Ok(())
}

/// Hardware decoder factories for one codec, most preferred first.
///
/// NVIDIA first because gpu-test — the sanctioned validation host — is an RTX 5090, then VA-API for
/// AMD and Intel. This is the GTK shell's order ([`DecodeTail::Paintable`]); the GPUI shell's
/// Wayland tail takes only the VA family ([`choose_decoder_with`]). `nvcodec`'s stateless variants (`nvh264sldec`) are listed after the stateful ones
/// because they are what a driver without the dedicated NVDEC entrypoint registers instead, so
/// finding one still means hardware decode.
fn hardware_decoders(codec: VideoCodec) -> &'static [&'static str] {
    match codec {
        VideoCodec::H264 => &["nvh264dec", "nvh264sldec", "vah264dec"],
        VideoCodec::H265 => &["nvh265dec", "nvh265sldec", "vah265dec"],
        VideoCodec::Av1 => &["nvav1dec", "nvav1sldec", "vaav1dec"],
    }
}

/// The software decoders this adapter refuses to use, named so the failure can say what it found.
fn software_decoders(codec: VideoCodec) -> &'static [&'static str] {
    match codec {
        VideoCodec::H264 => &["avdec_h264", "openh264dec"],
        VideoCodec::H265 => &["avdec_h265"],
        VideoCodec::Av1 => &["avdec_av1", "dav1ddec"],
    }
}

/// The first hardware decoder factory that resolves for `codec`, if any.
///
/// Memoised: the GStreamer registry does not change within a process, and this is consulted from
/// the log line, the identity, and every branch attach.
fn preferred_decoder(codec: VideoCodec) -> Option<&'static str> {
    static RESOLVED: OnceLock<[Option<&'static str>; 3]> = OnceLock::new();
    let resolved = RESOLVED.get_or_init(|| {
        [VideoCodec::H264, VideoCodec::H265, VideoCodec::Av1].map(|codec| {
            hardware_decoders(codec)
                .iter()
                .copied()
                .find(|factory| gst::ElementFactory::find(factory).is_some())
        })
    });
    resolved[codec_index(codec)]
}

fn codec_index(codec: VideoCodec) -> usize {
    match codec {
        VideoCodec::H264 => 0,
        VideoCodec::H265 => 1,
        VideoCodec::Av1 => 2,
    }
}

/// Build the hardware decoder for `codec` for the current session's present tail, or fail with a
/// message an operator can act on.
///
/// The failure deliberately lists both what was looked for and any software decoder that *is*
/// installed, because "no hardware decoder" and "a software decoder is sitting right there and was
/// refused" are different situations and the log should not make them look the same.
pub(crate) fn make_video_decoder(codec: VideoCodec) -> anyhow::Result<gst::Element> {
    make_video_decoder_for(codec, &session_tail())
}

/// Build the hardware decoder [`choose_decoder_with`] picks for `tail`.
pub(crate) fn make_video_decoder_for(
    codec: VideoCodec,
    tail: &DecodeTail,
) -> anyhow::Result<gst::Element> {
    let choice = choose_decoder(codec, tail).map_err(anyhow::Error::msg)?;
    if let Some(warning) = &choice.off_device {
        crate::log_line!("photon-gstreamer: {warning}");
    }
    if let DecodeTail::Wayland { render_node } = tail {
        crate::log_line!(
            "photon-gstreamer: {} decoder {} for the Wayland tail (the compositor draws on {})",
            codec.label(),
            choice.factory,
            render_node
                .as_deref()
                .unwrap_or("an unreported render node"),
        );
    }
    Ok(gst::ElementFactory::make(&choice.factory)
        .name("video-decoder")
        .build()?)
}

/// Factory name of the decoder this session's branch instantiates, for logs and the evidence
/// record.
pub(crate) fn video_decoder_name(codec: VideoCodec) -> &'static str {
    session_decoder(codec)
        .map(|choice| intern(choice.factory))
        .unwrap_or("none")
}

/// Whether that decoder is hardware: [`make_video_decoder`] builds no other, so a branch that
/// attached is on hardware.
pub(crate) fn video_decoder_is_hardware(_codec: VideoCodec) -> bool {
    true
}

// --- decoder choice by present tail ----------------------------------------------------------

/// The present tail a decoder feeds, which decides what its frames must be importable by.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum DecodeTail {
    /// `gtk4paintablesink` (the GTK shell, or `Headless`). It imports what it can and copies the
    /// rest, so the fixed order of [`hardware_decoders`] holds.
    Paintable,
    /// The GPUI shell's dmabuf subsurface ([`super::wayland_present`]). The compositor imports the
    /// decoder's dmabufs, so they must be on the compositor's GPU, and `nvcodec` cannot export
    /// dmabufs at all: only the VA family qualifies. `render_node` is the compositor's
    /// (`/dev/dri/renderD128`), from `zwp_linux_dmabuf_feedback_v1.main_device`, when it said.
    Wayland { render_node: Option<String> },
}

/// A VA decoder factory registered for one codec, and the render node it decodes on (its
/// `device-path`). The va plugin registers `vah264dec` for the first device and
/// `varenderD129h264dec` (and so on) for each further one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct VaDecoder {
    pub(crate) factory: String,
    pub(crate) device: Option<String>,
}

/// The decoder a tail gets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DecoderChoice {
    pub(crate) factory: String,
    /// Set when the compositor named its GPU and no VA decoder runs on it, so another GPU's is
    /// used: logged, because the compositor may refuse its dmabufs (which then fails by name at
    /// the first frame).
    pub(crate) off_device: Option<String>,
}

/// Choose the decoder for `codec` on `tail`. `present` says whether a fixed factory name is
/// registered; `va_decoders` lists the VA decoders registered for a codec, plain `va<codec>dec`
/// first. Both are injected so the choice is tested without installing or removing a plugin.
///
/// Never a software decoder: an error when no hardware decoder fits the tail.
pub(crate) fn choose_decoder_with(
    codec: VideoCodec,
    tail: &DecodeTail,
    present: impl Fn(&str) -> bool,
    va_decoders: impl Fn(VideoCodec) -> Vec<VaDecoder>,
) -> Result<DecoderChoice, String> {
    match tail {
        DecodeTail::Paintable => hardware_decoders(codec)
            .iter()
            .find(|factory| present(factory))
            .map(|factory| DecoderChoice {
                factory: (*factory).to_owned(),
                off_device: None,
            })
            .ok_or_else(|| no_hardware_decoder_message(codec, &present)),
        DecodeTail::Wayland { render_node } => {
            let va = va_decoders(codec);
            if let Some(node) = render_node {
                if let Some(matching) = va.iter().find(|va| va.device.as_deref() == Some(node)) {
                    return Ok(DecoderChoice {
                        factory: matching.factory.clone(),
                        off_device: None,
                    });
                }
            }
            if let Some(first) = va.first() {
                let off_device = render_node.as_ref().map(|node| {
                    format!(
                        "the compositor draws on {node}, which has no VA-API {} decoder; decoding \
                         on {} ({}) instead. If the compositor cannot import that GPU's dmabufs \
                         the first frame fails by name",
                        codec.label(),
                        first.device.as_deref().unwrap_or("an unknown render node"),
                        first.factory,
                    )
                });
                return Ok(DecoderChoice {
                    factory: first.factory.clone(),
                    off_device,
                });
            }
            Err(no_va_decoder_message(
                codec,
                render_node.as_deref(),
                &present,
            ))
        }
    }
}

/// [`choose_decoder_with`] on this process's GStreamer registry.
fn choose_decoder(codec: VideoCodec, tail: &DecodeTail) -> Result<DecoderChoice, String> {
    choose_decoder_with(
        codec,
        tail,
        |factory| gst::ElementFactory::find(factory).is_some(),
        registered_va_decoders,
    )
}

/// The compositor's render node, read when a Wayland session starts ([`start_session`]), or by
/// the capability probe from the shell's registered target before any session
/// ([`known_compositor_render_node`]).
static COMPOSITOR_RENDER_NODE: Mutex<Option<String>> = Mutex::new(None);

/// The compositor's render node as last read; when none has been, read now from the newest live
/// target the shell registered (its letterbox exists from the window's start), and remembered.
/// `None` with no live target, or when the compositor names no device.
fn known_compositor_render_node() -> Option<String> {
    let known = COMPOSITOR_RENDER_NODE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    if known.is_some() {
        return known;
    }
    let target = WaylandSurfaceTarget::newest_live()?;
    let render_node = super::wayland_present::compositor_render_node(&target);
    crate::log_line!(
        "photon-gstreamer: for the capability probe, the compositor draws on {}",
        render_node
            .as_deref()
            .unwrap_or("an unreported render node")
    );
    let mut slot = COMPOSITOR_RENDER_NODE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    // A session that started meanwhile read it too: its answer stands.
    if slot.is_none() {
        slot.clone_from(&render_node);
    }
    slot.clone()
}

/// The tail the current session took (one engine runs at a time).
fn session_tail() -> DecodeTail {
    if wayland_tail_active() {
        DecodeTail::Wayland {
            render_node: COMPOSITOR_RENDER_NODE
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone(),
        }
    } else {
        DecodeTail::Paintable
    }
}

fn session_decoder(codec: VideoCodec) -> Result<DecoderChoice, String> {
    choose_decoder(codec, &session_tail())
}

/// The suffix every VA decoder factory for `codec` ends with.
fn va_decoder_suffix(codec: VideoCodec) -> &'static str {
    match codec {
        VideoCodec::H264 => "h264dec",
        VideoCodec::H265 => "h265dec",
        VideoCodec::Av1 => "av1dec",
    }
}

/// The VA decoders for `codec` in this registry, with their render nodes: `va<codec>dec` first,
/// then the per-device ones by name.
fn registered_va_decoders(codec: VideoCodec) -> Vec<VaDecoder> {
    let suffix = va_decoder_suffix(codec);
    let plain = format!("va{suffix}");
    let mut found: Vec<VaDecoder> = gst::Registry::get()
        .features(gst::ElementFactory::static_type())
        .into_iter()
        .filter_map(|feature| feature.downcast::<gst::ElementFactory>().ok())
        .filter(|factory| {
            let name = factory.name();
            name.starts_with("va") && name.ends_with(suffix) && !name.contains("alpha")
        })
        .map(|factory| VaDecoder {
            factory: factory.name().to_string(),
            device: va_device_path(&factory),
        })
        .collect();
    found.sort_by(|a, b| (a.factory != plain, &a.factory).cmp(&(b.factory != plain, &b.factory)));
    found
}

/// A VA factory's render node: its read-only `device-path`, which the element reports from the
/// device its factory was registered for. The property is set per instance, not as the class
/// default, so an element is made (it opens no display until it starts) and the answer is
/// memoised per factory.
fn va_device_path(factory: &gst::ElementFactory) -> Option<String> {
    static PATHS: Mutex<Vec<(String, Option<String>)>> = Mutex::new(Vec::new());
    let name = factory.name().to_string();
    let mut paths = PATHS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some((_, path)) = paths.iter().find(|(known, _)| *known == name) {
        return path.clone();
    }
    let path = factory.create().build().ok().and_then(|element| {
        element
            .find_property("device-path")
            .is_some()
            .then(|| element.property::<Option<String>>("device-path"))
            .flatten()
    });
    paths.push((name, path.clone()));
    path
}

/// Names a factory chosen at run time with a `'static` lifetime, for the `&'static str` the
/// platform adapters share. Bounded: there are only so many decoder factories.
fn intern(name: String) -> &'static str {
    static NAMES: Mutex<Vec<&'static str>> = Mutex::new(Vec::new());
    let mut names = NAMES
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(found) = names.iter().find(|known| **known == name) {
        return found;
    }
    let leaked: &'static str = Box::leak(name.into_boxed_str());
    names.push(leaked);
    leaked
}

/// The refusal when no hardware decoder resolved (the GTK shell's fixed order).
fn no_hardware_decoder_message(codec: VideoCodec, present: &impl Fn(&str) -> bool) -> String {
    format!(
        "no hardware {} decoder: none of [{}] resolved in this GStreamer registry ({}). Check \
         that the NVIDIA driver volume is mounted (nvcodec) or that a render node is available \
         (va)",
        codec.label(),
        hardware_decoders(codec).join(", "),
        software_refusal(codec, present),
    )
}

/// The refusal when the Wayland tail has no VA decoder for `codec`.
fn no_va_decoder_message(
    codec: VideoCodec,
    render_node: Option<&str>,
    present: &impl Fn(&str) -> bool,
) -> String {
    let nvidia: Vec<&str> = hardware_decoders(codec)
        .iter()
        .copied()
        .filter(|factory| factory.starts_with("nv") && present(factory))
        .collect();
    format!(
        "no hardware {codec} decoder for the Wayland video surface: it needs a VA-API decoder \
         (va{suffix}, or va<renderD…>{suffix}) on the compositor's GPU ({gpu}), because the \
         compositor imports the decoder's dmabufs and nvcodec cannot export them{nvidia}. Install \
         the VA-API driver for that GPU (Intel: intel-media-driver; AMD: Mesa's radeonsi; in the \
         Flatpak, the matching org.freedesktop.Platform.VAAPI or GL extension) ({software})",
        codec = codec.label(),
        suffix = va_decoder_suffix(codec),
        gpu = render_node.unwrap_or("not reported by the compositor"),
        nvidia = if nvidia.is_empty() {
            String::new()
        } else {
            format!(
                " ({} is installed and cannot serve this tail)",
                nvidia.join(", ")
            )
        },
        software = software_refusal(codec, present),
    )
}

/// What a refusal says about installed software decoders.
fn software_refusal(codec: VideoCodec, present: &impl Fn(&str) -> bool) -> String {
    let available: Vec<&str> = software_decoders(codec)
        .iter()
        .copied()
        .filter(|factory| present(factory))
        .collect();
    if available.is_empty() {
        "no software decoder is installed either".to_string()
    } else {
        format!(
            "{} is installed and was refused: a certified profile decoded in software is not the \
             product this client ships, and accepting it would invalidate every latency number \
             measured against it",
            available.join(", ")
        )
    }
}

/// Whether this machine can decode H.264 in hardware.
///
/// Unlike VideoToolbox there is no framework call to ask, so the answer is obtained by decoding:
/// [`probe_decode`] runs a few frames through the selected decoder and reports whether any came
/// out. A registered factory is not enough — it means the plugin loaded, not that this GPU has an
/// engine for this codec. `QUASAR_FORCE_NO_HW_DECODE=1` forces the negative answer so the skip
/// path stays exercisable on a machine that does have hardware.
pub(crate) fn hardware_decode_available() -> bool {
    static AVAILABLE: OnceLock<bool> = OnceLock::new();
    *AVAILABLE.get_or_init(|| {
        if std::env::var_os("QUASAR_FORCE_NO_HW_DECODE").is_some_and(|value| value != "0") {
            crate::log_line!(
                "photon-gstreamer: hardware decode forced UNAVAILABLE by QUASAR_FORCE_NO_HW_DECODE"
            );
            return false;
        }
        match preferred_decoder(VideoCodec::H264).filter(|_| probe_decode(VideoCodec::H264)) {
            Some(factory) => {
                crate::log_line!("photon-gstreamer: hardware H.264 decode available via {factory}");
                true
            }
            None => {
                crate::log_line!(
                    "photon-gstreamer: hardware H.264 decode UNAVAILABLE — none of [{}] \
                     registered; decode-dependent tests will skip",
                    hardware_decoders(VideoCodec::H264).join(", ")
                );
                false
            }
        }
    })
}

/// Encoders the decode probe may use to produce a sample, most preferred first.
///
/// A *software* encoder is perfectly acceptable here and several are listed: the probe is proving
/// that the **decoder** decodes, and where the bitstream came from does not bear on that. With none
/// of them installed nothing can be decoded, and [`driver_declares_decode`] answers instead.
fn probe_encoders(codec: VideoCodec) -> &'static [&'static str] {
    match codec {
        VideoCodec::H264 => &["nvh264enc", "vah264enc", "x264enc", "openh264enc"],
        VideoCodec::H265 => &["nvh265enc", "vah265enc", "x265enc"],
        VideoCodec::Av1 => &["nvav1enc", "vaav1enc", "svtav1enc", "rav1enc", "aomenc"],
    }
}

/// How long a probe may take before it is treated as a failure. Generous: a cold CUDA context on
/// first use is the slow part, and it is paid once per process.
const DECODE_PROBE_TIMEOUT: gst::ClockTime = gst::ClockTime::from_seconds(15);

/// Frames the probe encodes. Enough for the decoder to emit several after any reorder delay,
/// small enough that three codecs cost a fraction of a second on warm hardware.
const DECODE_PROBE_FRAMES: i32 = 8;

/// Decode a few frames of `codec` on this machine, and report whether any came out.
///
/// **Why a probe rather than "the element factory resolved".** A registered decoder means the
/// plugin loaded, which is a statement about the software. Whether *this* GPU has an engine for
/// *this* codec is a different question, and on Linux the two come apart constantly: `nvav1dec`
/// registers on every NVIDIA card the `nvcodec` plugin supports, but AV1 decode is Ampere-and-later
/// silicon. A device-capability report built from factory presence tells the server this client can
/// play a profile it would then fail to start — and the server routes on that report, so the cost
/// lands on the player as a session that will not run.
///
/// The pipeline is `videotestsrc → encoder → parser → decoder → fakesink`, and the verdict is the
/// count of buffers that actually left the decoder's src pad. Not "the pipeline reached PLAYING":
/// a decoder with no hardware behind it can negotiate and then produce nothing.
fn probe_decode(codec: VideoCodec) -> bool {
    let Some(decoder_name) = preferred_decoder(codec) else {
        return false;
    };
    probe_decode_through(codec, decoder_name)
}

/// The bitstream a decoder for `codec` takes.
fn stream_media_type(codec: VideoCodec) -> &'static str {
    match codec {
        VideoCodec::H264 => "video/x-h264",
        VideoCodec::H265 => "video/x-h265",
        VideoCodec::Av1 => "video/x-av1",
    }
}

/// What a decoder factory says it takes: its sink pad template, read without making an element.
fn decoder_sink_caps(decoder_name: &str) -> Option<gst::Caps> {
    gst::ElementFactory::find(decoder_name)?
        .static_pad_templates()
        .iter()
        .find(|template| template.direction() == gst::PadDirection::Sink)
        .map(|template| template.caps())
}

/// The profile a decoder must list before a stream may be promised to it, as GStreamer's caps name it.
///
/// H.264 streams come as constrained baseline up to high, and the Linux capability report offers the
/// server all of them at once, so only the highest will do: a high decoder takes the others too.
/// H.265 is offered as `profile-id=1`, which is main. AV1 is offered without a profile, which means
/// profile 0, and GStreamer calls that main.
fn stream_profile(codec: VideoCodec) -> &'static str {
    match codec {
        VideoCodec::H264 => "high",
        VideoCodec::H265 | VideoCodec::Av1 => "main",
    }
}

/// Whether the GPU's driver itself lists what a `codec` stream needs, or why that cannot be said: the
/// answer when no encoder is installed, so nothing can be decoded to find out. A GPU that decodes and
/// cannot encode is a real machine, and calling it unsupported would refuse it sessions it can play.
///
/// Only for the VA decoders. The `va` plugin asks the driver for its decode profiles when it
/// registers, and writes them into the decoder's sink pad template, so the template must have
/// [`stream_profile`]. That the decoder exists only says that there is some profile. Caps with no
/// `profile` at all are not the driver's list, and nothing is assumed from them. An nvcodec factory
/// proves less ([`probe_decode`]), so it stays a no.
fn driver_declares_decode(
    codec: VideoCodec,
    decoder_name: &str,
    sink_caps: Option<&gst::Caps>,
) -> Result<(), String> {
    if !decoder_name.starts_with("va") {
        return Err(format!(
            "{decoder_name} is not a VA decoder, whose caps are the driver's own list"
        ));
    }
    let (media_type, profile) = (stream_media_type(codec), stream_profile(codec));
    let caps = sink_caps.ok_or_else(|| format!("{decoder_name} has no sink caps"))?;
    let named: Vec<_> = caps
        .iter()
        .filter(|structure| structure.name() == media_type)
        .collect();
    let wanted = gst::Structure::builder(media_type)
        .field("profile", profile)
        .build();
    if named
        .iter()
        .any(|structure| structure.has_field("profile") && structure.can_intersect(&wanted))
    {
        Ok(())
    } else if named.is_empty() {
        Err(format!("{decoder_name} does not take {media_type}: {caps}"))
    } else if named
        .iter()
        .all(|structure| !structure.has_field("profile"))
    {
        Err(format!(
            "the caps of {decoder_name} name no profile, and {profile} is not assumed: {caps}"
        ))
    } else {
        Err(format!(
            "the driver does not list the {profile} profile for {decoder_name}: {caps}"
        ))
    }
}

/// The tallest 16:9 picture that a decoder's sink caps take for `codec`, or `None` where they give no
/// size. A height is only reached with its width: a decoder for 2048 by 2048 takes 1152 lines, not 2048.
/// Caps with several structures, one for some of the profiles each, count where the stream's is in.
fn caps_max_height(codec: VideoCodec, caps: &gst::Caps) -> Option<u32> {
    let largest = |structure: &gst::StructureRef, field: &str| {
        structure
            .get::<gst::IntRange<i32>>(field)
            .map(|range| range.max())
            .or_else(|_| structure.get::<i32>(field))
            .ok()
            .and_then(|size| u32::try_from(size).ok())
    };
    let wanted = gst::Structure::builder(stream_media_type(codec))
        .field("profile", stream_profile(codec))
        .build();
    caps.iter()
        .filter(|structure| structure.can_intersect(&wanted))
        .filter_map(|structure| {
            let (width, height) = (largest(structure, "width")?, largest(structure, "height")?);
            Some(height.min((u64::from(width) * 9 / 16) as u32))
        })
        .max()
}

/// `asked`, or less when a decoder of a codec in `playable` takes less. The report has one height for
/// all codecs, so the smallest limit counts: a stream of any of them must fit.
fn reported_height(tail: &DecodeTail, playable: [bool; 3], asked: u32) -> u32 {
    [VideoCodec::H264, VideoCodec::H265, VideoCodec::Av1]
        .into_iter()
        .filter(|codec| playable[codec_index(*codec)])
        .filter_map(|codec| {
            let factory = choose_decoder(codec, tail).ok()?.factory;
            let limit = caps_max_height(codec, &decoder_sink_caps(&factory)?)?;
            if limit < asked {
                crate::log_line!(
                    "photon-gstreamer: {factory} takes up to {limit} lines of {}; not reporting {asked}",
                    codec.label()
                );
            }
            Some(limit)
        })
        .fold(asked, u32::min)
}

/// [`probe_decode`] through the named decoder factory.
fn probe_decode_through(codec: VideoCodec, decoder_name: &str) -> bool {
    let Some(encoder_name) = probe_encoders(codec)
        .iter()
        .copied()
        .find(|factory| gst::ElementFactory::find(factory).is_some())
    else {
        let sink_caps = decoder_sink_caps(decoder_name);
        return match driver_declares_decode(codec, decoder_name, sink_caps.as_ref()) {
            Ok(()) => {
                crate::log_line!(
                    "photon-gstreamer: {} hardware decode NOT PROBED — none of [{}] is installed \
                     to produce a sample. Reporting {} supported on the driver's word: \
                     {decoder_name} lists the {} profile, in {}",
                    codec.label(),
                    probe_encoders(codec).join(", "),
                    codec.label(),
                    stream_profile(codec),
                    sink_caps.map(|caps| caps.to_string()).unwrap_or_default(),
                );
                true
            }
            Err(reason) => {
                crate::log_line!(
                    "photon-gstreamer: {} decode cannot be probed — {decoder_name} is registered \
                     but none of [{}] is installed to produce a sample, and {reason}. Reporting {} \
                     unsupported rather than advertising a path nothing has exercised.",
                    codec.label(),
                    probe_encoders(codec).join(", "),
                    codec.label(),
                );
                false
            }
        };
    };
    match run_decode_probe(codec, encoder_name, decoder_name) {
        Ok(frames) if frames > 0 => {
            crate::log_line!(
                "photon-gstreamer: {} hardware decode probed OK — {frames} frames through \
                 {decoder_name} (sample from {encoder_name})",
                codec.label()
            );
            true
        }
        Ok(_) => {
            crate::log_line!(
                "photon-gstreamer: {} decode probe produced NO frames through {decoder_name}; \
                 reporting {} unsupported",
                codec.label(),
                codec.label()
            );
            false
        }
        Err(error) => {
            crate::log_line!(
                "photon-gstreamer: {} decode probe failed ({error:#}); reporting {} unsupported",
                codec.label(),
                codec.label()
            );
            false
        }
    }
}

/// Build and run one probe pipeline, returning how many frames left the decoder.
fn run_decode_probe(
    codec: VideoCodec,
    encoder_name: &str,
    decoder_name: &str,
) -> anyhow::Result<u64> {
    let (_, parser_name) = codec.elements();
    let pipeline = gst::Pipeline::new();
    let source = gst::ElementFactory::make("videotestsrc")
        .property("num-buffers", DECODE_PROBE_FRAMES)
        .build()?;
    // Small and even: encoders reject odd dimensions in 4:2:0, and a small frame keeps three
    // probes well under a second on warm hardware.
    let caps = gst::ElementFactory::make("capsfilter")
        .property(
            "caps",
            gst::Caps::builder("video/x-raw")
                .field("width", 320i32)
                .field("height", 240i32)
                .field("framerate", gst::Fraction::new(30, 1))
                .build(),
        )
        .build()?;
    let convert = gst::ElementFactory::make("videoconvert").build()?;
    let encoder = gst::ElementFactory::make(encoder_name).build()?;
    let parser = gst::ElementFactory::make(parser_name).build()?;
    let decoder = gst::ElementFactory::make(decoder_name).build()?;
    let sink = gst::ElementFactory::make("fakesink")
        .property("sync", false)
        .build()?;

    let elements = [&source, &caps, &convert, &encoder, &parser, &decoder, &sink];
    pipeline.add_many(elements)?;
    gst::Element::link_many(elements)?;

    let decoded = Arc::new(AtomicU64::new(0));
    let counter = decoded.clone();
    decoder
        .static_pad("src")
        .ok_or_else(|| anyhow::anyhow!("{decoder_name} has no src pad"))?
        .add_probe(gst::PadProbeType::BUFFER, move |_pad, _info| {
            counter.fetch_add(1, Ordering::Relaxed);
            gst::PadProbeReturn::Ok
        });

    // Failures are returned, never left to poison the process: a probe is a question, and a
    // machine that cannot answer it is a machine that reports the codec unsupported.
    let outcome = (|| -> anyhow::Result<()> {
        pipeline.set_state(gst::State::Playing)?;
        let bus = pipeline
            .bus()
            .ok_or_else(|| anyhow::anyhow!("probe pipeline has no bus"))?;
        match bus.timed_pop_filtered(
            DECODE_PROBE_TIMEOUT,
            &[gst::MessageType::Eos, gst::MessageType::Error],
        ) {
            Some(message) => match message.view() {
                gst::MessageView::Error(error) => Err(anyhow::anyhow!(
                    "{}: {}",
                    error.error(),
                    error.debug().unwrap_or_default()
                )),
                _ => Ok(()),
            },
            None => Err(anyhow::anyhow!(
                "no end-of-stream within {}s",
                DECODE_PROBE_TIMEOUT.seconds()
            )),
        }
    })();
    let _ = pipeline.set_state(gst::State::Null);
    outcome?;
    Ok(decoded.load(Ordering::Relaxed))
}

/// What this machine can decode in hardware, for the device-capability report.
///
/// Every codec reported here has been **decoded**, not merely found in the element registry — see
/// [`probe_decode`] for why the two are different questions on Linux and why the difference lands
/// on the player. The one exception is a VA decoder with no encoder installed to make a sample
/// ([`driver_declares_decode`]). The probe runs once per process, on whichever thread asks first; the caller is
/// the device-capability report, which already runs off the sign-in path.
pub fn hardware_decode_support(max_height: u32) -> crate::capability::HardwareDecode {
    // Reached from the device-capability probe, on its own thread, before any session exists — so
    // this is one of the two places that has to bring the registry up rather than assume it. See
    // [`preferred_decoder`] for why the initialization is here and not one level down.
    if let Err(error) = super::initialize_gstreamer() {
        crate::log_line!(
            "photon-gstreamer: GStreamer would not initialize ({error:#}); reporting no hardware \
             decode rather than guessing"
        );
        return crate::capability::HardwareDecode {
            h264: false,
            hevc: false,
            av1: false,
            max_height,
        };
    }
    static PROBED: OnceLock<[bool; 3]> = OnceLock::new();
    let probed = PROBED.get_or_init(|| probe_codecs(&DecodeTail::Paintable));
    crate::capability::HardwareDecode {
        h264: probed[codec_index(VideoCodec::H264)],
        hevc: probed[codec_index(VideoCodec::H265)],
        av1: probed[codec_index(VideoCodec::Av1)],
        max_height: reported_height(&DecodeTail::Paintable, *probed, max_height),
    }
}

/// What the GPUI shell's Wayland tail can play in hardware, for its device-capability report.
///
/// The same rule a session's decoder follows ([`choose_decoder_with`]): only the VA family, on the
/// compositor's render node (read from the shell's registered target, or by a session; else the
/// first VA device, as a session whose compositor names none). A codec only nvcodec decodes is not
/// advertised: the session could not present it. Probed once per render node: a report built
/// before the compositor's GPU was known is probed again once it is.
pub fn wayland_hardware_decode_support(max_height: u32) -> crate::capability::HardwareDecode {
    if let Err(error) = super::initialize_gstreamer() {
        crate::log_line!(
            "photon-gstreamer: GStreamer would not initialize ({error:#}); reporting no hardware \
             decode rather than guessing"
        );
        return crate::capability::HardwareDecode {
            h264: false,
            hevc: false,
            av1: false,
            max_height,
        };
    }
    static PROBED: Mutex<Vec<(Option<String>, [bool; 3])>> = Mutex::new(Vec::new());
    let render_node = known_compositor_render_node();
    let tail = DecodeTail::Wayland {
        render_node: render_node.clone(),
    };
    let mut probes = PROBED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let probed = match probes.iter().find(|(node, _)| *node == render_node) {
        Some((_, probed)) => *probed,
        None => {
            let probed = probe_codecs(&tail);
            probes.push((render_node, probed));
            probed
        }
    };
    drop(probes);
    crate::capability::HardwareDecode {
        h264: probed[codec_index(VideoCodec::H264)],
        hevc: probed[codec_index(VideoCodec::H265)],
        av1: probed[codec_index(VideoCodec::Av1)],
        max_height: reported_height(&tail, probed, max_height),
    }
}

/// [`probed_codecs_with`] on this registry, decoding for real.
fn probe_codecs(tail: &DecodeTail) -> [bool; 3] {
    probed_codecs_with(
        tail,
        |factory| gst::ElementFactory::find(factory).is_some(),
        registered_va_decoders,
        missing_codec_elements,
        probe_decode_through,
    )
}

/// Which codecs (H.264, H.265, AV1) `tail` can play: each through the decoder
/// [`choose_decoder_with`] picks for that tail, and only when `decodes` says that decoder decoded.
/// A codec missing its depayloader or parser, or with no decoder for the tail, is not probed.
/// Everything is injected, so the rule is tested without a GPU.
pub(crate) fn probed_codecs_with(
    tail: &DecodeTail,
    present: impl Fn(&str) -> bool,
    va_decoders: impl Fn(VideoCodec) -> Vec<VaDecoder>,
    missing: impl Fn(VideoCodec) -> Vec<&'static str>,
    decodes: impl Fn(VideoCodec, &str) -> bool,
) -> [bool; 3] {
    [VideoCodec::H264, VideoCodec::H265, VideoCodec::Av1].map(|codec| {
        // A codec whose depayloader or parser is not installed is unsupported, full stop.
        // Probing it would build a pipeline that cannot link and report the same `false`
        // through a far less specific message.
        let absent = missing(codec);
        if !absent.is_empty() {
            crate::log_line!(
                "photon-gstreamer: {} reported UNSUPPORTED — missing [{}]. The server will \
                 not offer it and the launch ladder will skip it.",
                codec.label(),
                absent.join(", "),
            );
            return false;
        }
        match choose_decoder_with(codec, tail, &present, &va_decoders) {
            Ok(choice) => decodes(codec, &choice.factory),
            Err(reason) => {
                crate::log_line!(
                    "photon-gstreamer: {} reported UNSUPPORTED — {reason}",
                    codec.label()
                );
                false
            }
        }
    })
}

/// Whether the GTK video sink honours the pipeline clock. Off by default (present on arrival);
/// `PHOTON_VIDEO_SINK_SYNC=1`, `true` or `on` turns the clock back on. Read once and logged.
fn video_sink_sync() -> bool {
    static SYNC: OnceLock<bool> = OnceLock::new();
    *SYNC.get_or_init(|| {
        let sync = sync_requested(std::env::var("PHOTON_VIDEO_SINK_SYNC").ok().as_deref());
        crate::log_line!("photon-gstreamer: video sink sync={sync} (PHOTON_VIDEO_SINK_SYNC)");
        sync
    })
}

fn sync_requested(value: Option<&str>) -> bool {
    value.is_some_and(|value| {
        let value = value.trim();
        value == "1" || value.eq_ignore_ascii_case("true") || value.eq_ignore_ascii_case("on")
    })
}

/// One-second video health summary for the GTK tail, printed as a `photon-video:` line next to
/// the existing `photon-audio:` one, so a choppy stream can be split into "frames arrive unevenly"
/// (intervals), "frames wait after decode" (age) and "frames never reach the sink" (decoded vs
/// arrived). Submit-timed like everything else here: GTK reports no scanout callback.
///
/// Driven by frames, not a timer: a stall prints nothing until the next frame, so the line carries
/// `window_s` and a long window is itself the stall signal. The first frame only opens a window,
/// so no line is computed against a start that predates the stream.
#[derive(Default)]
struct VideoHealthWindow {
    /// `None` until the first frame.
    started: Option<Instant>,
    arrived: u64,
    decoded_at_start: u64,
    maps_at_start: u64,
    interval_sum_ms: f64,
    interval_max_ms: f64,
    intervals: u64,
    gaps_over_25ms: u64,
    gaps_over_50ms: u64,
    age_sum_ms: f64,
    age_max_ms: f64,
    ages: u64,
}

impl VideoHealthWindow {
    fn open(&mut self, now: Instant, decoded_total: u64, maps_total: u64) {
        *self = Self {
            started: Some(now),
            decoded_at_start: decoded_total,
            maps_at_start: maps_total,
            ..Self::default()
        };
    }

    /// Count one frame at the sink. Returns the summary line once a second has passed since the
    /// window opened; the frame that closes a window is counted in it.
    fn frame(
        &mut self,
        now: Instant,
        interval_ms: Option<f64>,
        age_ms: Option<f64>,
        decoded_total: u64,
        maps_total: u64,
    ) -> Option<String> {
        let Some(started) = self.started else {
            self.open(now, decoded_total, maps_total);
            return None;
        };
        self.arrived += 1;
        if let Some(ms) = interval_ms {
            self.intervals += 1;
            self.interval_sum_ms += ms;
            self.interval_max_ms = self.interval_max_ms.max(ms);
            self.gaps_over_25ms += u64::from(ms > 25.0);
            self.gaps_over_50ms += u64::from(ms > 50.0);
        }
        if let Some(ms) = age_ms {
            self.ages += 1;
            self.age_sum_ms += ms;
            self.age_max_ms = self.age_max_ms.max(ms);
        }
        let elapsed = now.duration_since(started).as_secs_f64();
        if elapsed < 1.0 {
            return None;
        }
        let mean = |sum: f64, n: u64| (n > 0).then(|| format!("{:.1}", sum / n as f64));
        let max = |value: f64, n: u64| (n > 0).then(|| format!("{value:.1}"));
        let dash = |value: Option<String>| value.unwrap_or_else(|| "-".to_owned());
        let line = format!(
            "photon-video: window_s={elapsed:.2} sink_fps={:.1} decoded_fps={:.1} \
             interval_mean_ms={} interval_max_ms={} gaps_gt25ms={} gaps_gt50ms={} \
             decode_to_sink_mean_ms={} decode_to_sink_max_ms={} cpu_copies={}",
            self.arrived as f64 / elapsed,
            decoded_total.saturating_sub(self.decoded_at_start) as f64 / elapsed,
            dash(mean(self.interval_sum_ms, self.intervals)),
            dash(max(self.interval_max_ms, self.intervals)),
            self.gaps_over_25ms,
            self.gaps_over_50ms,
            dash(mean(self.age_sum_ms, self.ages)),
            dash(max(self.age_max_ms, self.ages)),
            maps_total.saturating_sub(self.maps_at_start),
        );
        self.open(now, decoded_total, maps_total);
        Some(line)
    }
}

/// Accepted decoded formats, most preferred first.
///
/// `gtk4paintablesink` imports a `memory:DMABuf` or `memory:GLMemory` buffer into a `GdkPaintable`
/// without touching the pixels, which is the only route that keeps the CPU-copy count at zero. The
/// system-memory structures are listed last so a decoder that cannot export either still
/// negotiates — and every frame that takes that route is counted as a copy (MED-02's gate, applied
/// to this platform).
pub(crate) fn decoded_video_caps() -> gst::Caps {
    let raw = || gst::Structure::builder("video/x-raw").build();
    gst::Caps::builder_full()
        // Left unconstrained on purpose: the DMABuf format is `DMA_DRM` plus a `drm-format` the
        // decoder and the sink negotiate between themselves, and naming one here would rule out
        // every modifier the GPU actually produces.
        .structure_with_features(raw(), gst::CapsFeatures::new(["memory:DMABuf"]))
        .structure_with_features(raw(), gst::CapsFeatures::new(["memory:GLMemory"]))
        // System memory, 8-bit and 10-bit. Reaching these means the sink will upload, and the
        // branch counts every frame that does.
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

// --- present ---------------------------------------------------------------------------------

/// The presentation surface the engine hands decoded frames to on this platform.
///
/// On Linux the GStreamer pipeline *is* the present path — `gtk4paintablesink` renders into a
/// `GdkPaintable` the GTK shell owns, and the Wayland tail commits from the appsink's streaming
/// thread — so there is no sink object for the engine to drive. What the sink carries is which
/// tail to build: the shell's Wayland target, or none.
pub trait PresentSink: Send {
    /// The GPUI shell's video surface, when this session presents into it.
    fn wayland_target(&self) -> Option<Arc<WaylandSurfaceTarget>> {
        None
    }
}

/// The GTK shell's sink: presentation happens in `gtk4paintablesink`, in the pipeline.
#[derive(Debug, Default)]
pub struct PaintableSink;

impl PresentSink for PaintableSink {}

/// The GPUI shell's sink: the decoder's dmabufs on its Wayland subsurface
/// ([`super::wayland_present`]).
#[derive(Debug)]
pub struct WaylandSink(pub Arc<WaylandSurfaceTarget>);

impl PresentSink for WaylandSink {
    fn wayland_target(&self) -> Option<Arc<WaylandSurfaceTarget>> {
        Some(Arc::clone(&self.0))
    }
}

/// Everything the presentation tail reports into, shared between the engine and the sink probe.
struct TailShared {
    latency: Arc<Mutex<LatencyInstrument>>,
    first_frame: Arc<std::sync::atomic::AtomicBool>,
    observer: Arc<dyn SessionObserver>,
    recovery: RecoveryState,
    present_health: PresentHealth,
    /// The shell's subsurface, for the Wayland tail; `None`: `gtk4paintablesink`.
    wayland: Option<Arc<WaylandSurfaceTarget>>,
    /// The Wayland tail's presenter, also held by its appsink callbacks. Taken and closed when the
    /// pipeline stops ([`PresentPacer::stop`]), so its objects and held samples go while the
    /// shell's surface is still live, whichever drops last.
    presenter: Mutex<Option<Arc<super::wayland_present::Presenter>>>,
}

/// The engine's handle on the present path.
///
/// On Apple this paces a Metal render thread. On Linux the sink presents on arrival (unclocked by
/// default) and the compositor's frame clock paces the window, so there is nothing to pace: the type exists to carry the reporting handles the
/// presentation tail needs, and its pacing methods are honest no-ops rather than a second,
/// competing scheduler layered on top of the one already doing the work.
#[derive(Clone, Default)]
pub(crate) struct PresentPacer {
    shared: Option<Arc<TailShared>>,
}

impl PresentPacer {
    /// Display-link pacing is the compositor's, not ours. Recorded so the diagnostic is truthful.
    pub(crate) fn set_paced(&self, enabled: bool) {
        crate::log_line!(
            "photon-gstreamer: present pacing request ({enabled}) ignored: {} presents on \
             arrival and the compositor's frame clock paces the window",
            present_tail_label()
        );
    }

    /// No-op: there is no worker thread waiting on ticks.
    pub(crate) fn tick(&self) {}

    /// No-op: the paintable follows its widget's allocation, and the Wayland picture is fitted
    /// into the shell's region (which the shell keeps in the target) at every present, so the
    /// shell resizes, not the engine.
    pub(crate) fn reconfigure_surface(&self, width_px: u32, height_px: u32, generation: u64) {
        crate::log_line!(
            "photon-gstreamer: surface generation {generation}: {width_px}x{height_px}; {}",
            if self
                .shared
                .as_ref()
                .is_some_and(|shared| shared.wayland.is_some())
            {
                "the picture is fitted into the shell's region at the next present"
            } else {
                "the widget's own allocation, which the paintable follows"
            }
        );
    }

    /// The pipeline's own state change is the teardown; the one thing left to do here is stop the
    /// shell's frame clock feeding a finished session's playout health (#173). GTK's clock keeps
    /// ticking as long as the window is mapped, and it has no idea a session ended.
    pub(crate) fn stop(&self) {
        retire_present_health();
        if let Some(shared) = &self.shared {
            let presenter = shared
                .presenter
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .take();
            if let Some(presenter) = presenter {
                presenter.close();
            }
        }
    }
}

/// Everything the Linux present path needs from the neutral engine.
pub(crate) struct PresentPathArgs<S> {
    pub(crate) sink: S,
    pub(crate) latency: Arc<Mutex<LatencyInstrument>>,
    pub(crate) first_frame: Arc<std::sync::atomic::AtomicBool>,
    pub(crate) observer: Arc<dyn SessionObserver>,
    pub(crate) telemetry: Option<CandidateTelemetry>,
    pub(crate) fatal_tx: mpsc::UnboundedSender<FatalReason>,
    pub(crate) recovery: RecoveryState,
    pub(crate) present_health: PresentHealth,
}

/// The handles the engine keeps hold of once the present path is running.
pub(crate) struct PresentPath {
    pub(crate) pacer: PresentPacer,
    pub(crate) native_surface_supported: bool,
    pub(crate) worker: Option<std::thread::JoinHandle<()>>,
}

/// Prepare the Linux present path. Nothing is started: the sink is an element in the pipeline the
/// decode branch is about to build, so the "worker" is GStreamer's own streaming thread.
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
    // The sink is a unit type on this platform (the GStreamer sink element is the present path),
    // and a present failure arrives as a bus ERROR the engine's watch already forwards, so neither
    // the sink nor the fatal channel has anything to own here. The telemetry handle is taken by
    // the video tail instead, which is where every per-frame number is closed out.
    let wayland = sink.wayland_target();
    drop(sink);
    drop(fatal_tx);
    drop(telemetry);
    publish_present_health(&present_health);
    Ok(PresentPath {
        pacer: PresentPacer {
            shared: Some(Arc::new(TailShared {
                latency,
                first_frame,
                observer,
                recovery,
                present_health,
                wayland,
                presenter: Mutex::new(None),
            })),
        },
        // The tail asks for DMABuf/GL memory first; whether a given frame actually arrives that way
        // is decided per frame, at the probe below, and counted when it does not.
        native_surface_supported: true,
        worker: None,
    })
}

/// The shell's hook for the video sink a session renders through.
///
/// Called on a GStreamer thread, once per session. Read the `paintable` property from the element
/// on the **GTK main thread** — that property is a `GdkPaintable`, and GTK objects may only be
/// touched there. The usual shape is: forward the element to the main context, then read.
type VideoSinkObserver = Box<dyn Fn(gst::Element) + Send + Sync>;

static VIDEO_SINK_OBSERVER: Mutex<Option<VideoSinkObserver>> = Mutex::new(None);

/// The current session's video sink, or `None` before a video branch has been attached.
///
/// A shell that missed the observer callback — it registered late, or its main loop was not
/// running yet — can ask for the sink directly rather than wait for a notification that has
/// already been delivered.
static VIDEO_SINK: Mutex<Option<gst::Element>> = Mutex::new(None);

/// Register the callback that is told when a session's video sink exists.
pub fn set_video_sink_observer(observer: VideoSinkObserver) {
    if let Ok(mut slot) = VIDEO_SINK_OBSERVER.lock() {
        *slot = Some(observer);
    }
}

/// Forget the registered callback. Call it before dropping whatever the callback captured.
pub fn clear_video_sink_observer() {
    if let Ok(mut slot) = VIDEO_SINK_OBSERVER.lock() {
        *slot = None;
    }
}

/// The video sink the current session renders through, if a video branch has been attached.
pub fn video_sink() -> Option<gst::Element> {
    VIDEO_SINK.lock().ok().and_then(|slot| slot.clone())
}

/// The current session's present-health sink, or `None` when no video branch is running.
///
/// A separate handle from the one the tail holds, because the two are written from different
/// threads: the tail's lives on the GStreamer streaming thread, this one is read on the shell's
/// GTK main thread. Cleared when the pipeline stops, so a frame clock that keeps ticking between
/// sessions — GTK's does — cannot pour intervals into a finished session's window.
static PRESENT_HEALTH: Mutex<Option<PresentHealth>> = Mutex::new(None);

/// The last frame the shell reported a usable presentation time for: `(frame counter, µs)`.
static LAST_PRESENTED_FRAME: Mutex<Option<(i64, i64)>> = Mutex::new(None);

/// Take one completed GTK frame's presentation timing from the shell (#173).
///
/// `frame_counter` and `presentation_time_us` are `GdkFrameTimings::frame_counter` and
/// `GdkFrameTimings::presentation_time` for a frame whose timings are **complete**. The shell
/// reads them; every rule about what they mean is here, because the shell is not where policy
/// lives and because these three rules are the whole difficulty:
///
/// **Zero is not a time.** `presentation_time` is 0 whenever the compositor reported none — the
/// Wayland presentation-time protocol is optional and X11 backends generally have nothing. A zero
/// does not merely get skipped, it *breaks the chain*: the next usable reading must not be
/// differenced against a stale one across an unknown gap. This is the same guard the Apple
/// observer applies to a skipped drawable, for the same reason.
///
/// **Only consecutive frames make an interval.** GDK keeps a short history and the shell sweeps
/// it, so a shell that falls behind, or a frame whose timings never completed, leaves a hole.
/// Differencing across a hole would manufacture an interval two or three frames wide, and the
/// freeze rule would read it as a stall. A non-consecutive counter therefore re-anchors instead.
///
/// **Nothing is recorded until the shell reports.** No shell, no widget, or a window that is
/// hidden or unmapped means no frame clock and no readings, and the submit fallback stays live —
/// which is correct: an unmapped window presents nothing, and its cadence is not a presentation
/// cadence.
///
/// The first usable interval latches the scanout series permanently, exactly as a first
/// `CAMetalDrawable.presentedTime` does on Apple; see [`PresentHealth`].
pub fn record_frame_presentation(frame_counter: i64, presentation_time_us: i64) {
    let interval_ms = {
        let Ok(mut last) = LAST_PRESENTED_FRAME.lock() else {
            return;
        };
        presentation_interval_ms(&mut last, frame_counter, presentation_time_us)
    };
    let Some(interval_ms) = interval_ms else {
        return;
    };
    // Taken after the chain lock is released: the two are independent, and holding both would put
    // the GTK main thread behind whatever the streaming thread is doing to present health.
    if let Ok(health) = PRESENT_HEALTH.lock() {
        if let Some(health) = health.as_ref() {
            health.record_scanout_interval(interval_ms);
        }
    }
}

/// The interval one reported frame contributes, and the chain update that goes with it.
///
/// Separated from the statics so the three rules in [`record_frame_presentation`]'s docs can be
/// tested as rules rather than through a global the whole process shares. `last` is the chain
/// state; the return is the interval to record, if this frame produced one.
fn presentation_interval_ms(
    last: &mut Option<(i64, i64)>,
    frame_counter: i64,
    presentation_time_us: i64,
) -> Option<f64> {
    if presentation_time_us <= 0 {
        *last = None;
        return None;
    }
    let interval_ms = last.and_then(|(previous_counter, previous_us)| {
        (frame_counter == previous_counter.saturating_add(1))
            .then(|| (presentation_time_us - previous_us) as f64 / 1000.0)
            .filter(|interval| *interval > 0.0)
    });
    *last = Some((frame_counter, presentation_time_us));
    interval_ms
}

/// Publish the session's present health for [`record_frame_presentation`] to feed.
fn publish_present_health(health: &PresentHealth) {
    if let Ok(mut slot) = PRESENT_HEALTH.lock() {
        *slot = Some(health.clone());
    }
    if let Ok(mut last) = LAST_PRESENTED_FRAME.lock() {
        // A new session starts a new chain: the previous session's last presentation time is not
        // one end of an interval in this one.
        *last = None;
    }
}

/// Stop feeding present health. Called when the pipeline stops.
fn retire_present_health() {
    if let Ok(mut slot) = PRESENT_HEALTH.lock() {
        *slot = None;
    }
    if let Ok(mut last) = LAST_PRESENTED_FRAME.lock() {
        *last = None;
    }
}

fn publish_video_sink(sink: &gst::Element) {
    if let Ok(mut slot) = VIDEO_SINK.lock() {
        *slot = Some(sink.clone());
    }
    match VIDEO_SINK_OBSERVER.lock() {
        Ok(slot) => match slot.as_ref() {
            Some(observer) => observer(sink.clone()),
            None => crate::log_line!(
                "photon-gstreamer: no video sink observer registered; the decoded video has \
                 nowhere to be displayed"
            ),
        },
        Err(_) => crate::log_line!("photon-gstreamer: video sink observer lock is poisoned"),
    }
}

/// The per-frame books both tails close, from the same neutral counters: frames taken delivery
/// of, stale-frame drops across the latest-wins stages above, the running CPU-copy count, the
/// frame's age, the health line, and the first-frame one-shot. What the Apple tail closes out in
/// its appsink callback.
struct FrameBooks {
    shared: Option<Arc<TailShared>>,
    telemetry: Option<CandidateTelemetry>,
    cpu_maps: Arc<AtomicU64>,
    decoded_out: Arc<AtomicU64>,
    decoded_at: Arc<Mutex<DecodeStarts>>,
    decoded_seq: Arc<Mutex<DecodeStarts<u64>>>,
    capture_times: Arc<Mutex<CaptureTimes>>,
    upstream_drops: Mutex<super::video::UpstreamDrops>,
    zero_copy_logged: std::sync::atomic::AtomicBool,
    previous_arrival: Mutex<Option<Instant>>,
    health_window: Mutex<VideoHealthWindow>,
    /// The zero-copy route, for its one-time log line.
    route: &'static str,
}

/// What the books learnt of one frame, for the present that follows.
#[derive(Default)]
struct FrameFacts {
    /// When it left the decoder.
    decoded_at: Option<Instant>,
    /// The sender's `abs-capture-time`, NTP-64.
    capture_ntp64: Option<u64>,
}

impl FrameBooks {
    /// Count one frame the tail took delivery of now. `zero_copy`: it arrived in GPU memory (no
    /// full-frame CPU pass); `dims`: its size, when known.
    fn frame(
        &self,
        now: Instant,
        pts_ns: Option<u64>,
        zero_copy: bool,
        dims: Option<(u32, u32)>,
    ) -> FrameFacts {
        let telemetry = &self.telemetry;
        if zero_copy {
            if !self.zero_copy_logged.swap(true, Ordering::SeqCst) {
                crate::log_line!(
                    "photon-gstreamer: zero-copy present active ({}); full-frame CPU copies = 0",
                    self.route
                );
            }
        } else {
            let maps = self.cpu_maps.fetch_add(1, Ordering::Relaxed) + 1;
            if maps == 1 || maps.is_multiple_of(600) {
                crate::log_line!(
                    "photon-gstreamer: software present fallback: decoded frames arrive in system \
                     memory, full-frame CPU map/copy count={maps}"
                );
            }
        }

        // Decode-to-sink age, taken whether or not telemetry is on so the health line has it too
        // (and the map stays bounded either way).
        let decoded_at = pts_ns.and_then(|pts| {
            self.decoded_at
                .lock()
                .ok()
                .and_then(|mut exits| exits.take(pts))
        });
        // The capture stamp is drained whether or not it can be used, so the map stays bounded.
        let capture_ntp64 = pts_ns.and_then(|pts| {
            self.capture_times
                .lock()
                .ok()
                .and_then(|mut times| times.take(pts))
        });
        let facts = FrameFacts {
            decoded_at,
            capture_ntp64,
        };
        let Some(shared) = self.shared.as_ref() else {
            return facts;
        };
        if let Ok(mut instrument) = shared.latency.lock() {
            if let Some((width, height)) = dims {
                instrument.on_decoded_frame(width, height);
            }
            // Taking delivery at the sink is this platform's presentation event: it is what the
            // Apple tail calls `on_presented_frame` for. Without it the instrument's submit
            // series stayed empty, `first_frame_measurement()` returned `None`, and the one-shot
            // below could never fire on Linux (#153). Submit-timed, deliberately and under that
            // name: the scanout series is a separate one (MED-14).
            instrument.on_presented_frame();
        }
        // Arrival cadence at the sink (before any clock wait, which exists only under
        // PHOTON_VIDEO_SINK_SYNC=1). Submit cadence, not scanout.
        let mut arrival_interval_ms = None;
        if let Ok(mut previous) = self.previous_arrival.lock() {
            if let Some(previous) = previous.replace(now) {
                let interval_ms = now.duration_since(previous).as_secs_f64() * 1000.0;
                shared.present_health.record_submit_interval(interval_ms);
                arrival_interval_ms = Some(interval_ms);
                if let Some(telemetry) = telemetry {
                    telemetry.metric(
                        MetricName::PresentSubmitIntervalMs,
                        crate::media_candidate::MeasurementSource::PresentationAdapter,
                        interval_ms,
                    );
                }
            }
        }
        let age_ms = decoded_at.map(|at| now.duration_since(at).as_secs_f64() * 1000.0);
        if let Some(telemetry) = telemetry {
            telemetry.metric(
                MetricName::FullFrameCpuCopies,
                crate::media_candidate::MeasurementSource::PresentationAdapter,
                if zero_copy { 0.0 } else { 1.0 },
            );
            if let Some(age_ms) = age_ms {
                telemetry.metric(
                    MetricName::FrameAgeMs,
                    crate::media_candidate::MeasurementSource::PresentationAdapter,
                    age_ms,
                );
            }
            // Stale-frame accounting for the latest-wins stages above this tail: the gaps in the
            // decoder-exit numbers that arrive (#330).
            let sequence = pts_ns.and_then(|pts| {
                self.decoded_seq
                    .lock()
                    .ok()
                    .and_then(|mut seqs| seqs.take(pts))
            });
            let dropped = self
                .upstream_drops
                .lock()
                .map(|mut drops| drops.on_arrival(sequence))
                .unwrap_or(0);
            if dropped > 0 {
                telemetry.metric(
                    MetricName::StaleFrameDrops,
                    crate::media_candidate::MeasurementSource::PresentationAdapter,
                    dropped as f64,
                );
            }
        }
        if let Ok(mut window) = self.health_window.lock() {
            if let Some(line) = window.frame(
                now,
                arrival_interval_ms,
                age_ms,
                self.decoded_out.load(Ordering::Relaxed),
                self.cpu_maps.load(Ordering::Relaxed),
            ) {
                crate::log_line!("{line}");
            }
        }
        if !shared.first_frame.swap(true, Ordering::SeqCst) {
            complete_recovery(
                PeerConnectionId::Video,
                &shared.observer,
                telemetry.as_ref(),
                &shared.recovery,
            );
            shared
                .observer
                .on_conn_event(ConnEvent::Connected(PeerConnectionId::Video));
            shared.observer.on_conn_event(ConnEvent::FirstFrame);
            // Same one-shot as the Apple engine (#153): the stats tick is once a second, so a
            // short session could decode a first frame and report no time for it.
            if let Some((first_frame_ms, source)) = shared
                .latency
                .lock()
                .ok()
                .and_then(|instrument| instrument.first_frame_measurement())
            {
                shared
                    .observer
                    .on_first_frame_measured(first_frame_ms, source);
            }
            if let Some(telemetry) = telemetry {
                telemetry.event(CandidateEvent::FirstFrame);
            }
        }
        facts
    }
}

/// Build and link the Linux presentation tail: the Wayland one when the session was started on
/// the GPUI shell's subsurface, `capsfilter -> gtk4paintablesink` otherwise.
pub(crate) fn attach_video_tail(ctx: VideoTailContext) -> anyhow::Result<Vec<gst::Element>> {
    let VideoTailContext {
        latency,
        cpu_maps,
        telemetry,
        native_surface_supported,
        present_pacer,
        fatal_tx,
        decoded_out,
        decoded_at,
        decoded_seq,
        capture_times,
    } = ctx;
    // The neutral branch already owns these: `native_surface_supported` is this tail's own
    // answer echoed back, and the latency instrument is reached through the pacer's shared state.
    let _ = (native_surface_supported, latency);
    let shared = present_pacer.shared.clone();
    let wayland = shared.as_ref().and_then(|shared| shared.wayland.clone());
    let books = FrameBooks {
        shared,
        telemetry,
        cpu_maps,
        decoded_out,
        decoded_at,
        decoded_seq,
        capture_times,
        upstream_drops: Mutex::new(super::video::UpstreamDrops::default()),
        zero_copy_logged: std::sync::atomic::AtomicBool::new(false),
        previous_arrival: Mutex::new(None),
        health_window: Mutex::new(VideoHealthWindow::default()),
        route: zero_copy_path(),
    };
    match wayland {
        Some(target) => attach_wayland_tail(books, target, fatal_tx),
        // A sink failure arrives as a bus ERROR the engine's watch already forwards.
        None => attach_paintable_tail(books),
    }
}

/// The GPUI shell's tail: `capsfilter (DMABuf, DMA_DRM) -> appsink`, each sample presented on
/// the shell's subsurface from the streaming thread ([`super::wayland_present`]).
fn attach_wayland_tail(
    books: FrameBooks,
    target: Arc<WaylandSurfaceTarget>,
    fatal_tx: mpsc::UnboundedSender<FatalReason>,
) -> anyhow::Result<Vec<gst::Element>> {
    use super::wayland_present::{FrameStamp, Outcome, PresentError, Presenter};

    let hooks: Arc<dyn super::wayland_present::PresentHooks> = Arc::new(WaylandScanout::new(
        books.shared.as_ref(),
        books.telemetry.clone(),
    ));
    let presenter = Arc::new(Presenter::connect(target, hooks).map_err(|error| {
        anyhow::anyhow!("the Wayland video surface cannot be presented to: {error}")
    })?);
    // Closed by the pacer when the pipeline stops (`PresentPacer::stop`); a tail built again
    // closes the one it replaces.
    if let Some(shared) = books.shared.as_ref() {
        let replaced = shared
            .presenter
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .replace(Arc::clone(&presenter));
        if let Some(replaced) = replaced {
            replaced.close();
        }
    }
    let (capsfilter, sink) = super::wayland_present::tail_elements()?;
    let unsupported_reported = std::sync::atomic::AtomicBool::new(false);
    let failures = AtomicU64::new(0);
    sink.set_callbacks(
        gst_app::AppSinkCallbacks::builder()
            .new_sample(move |sink| {
                let sample = sink.pull_sample().map_err(|_| gst::FlowError::Eos)?;
                let now = Instant::now();
                let pts_ns = sample
                    .buffer()
                    .and_then(|buffer| buffer.pts())
                    .map(|pts| pts.nseconds());
                let (zero_copy, dims) = sample
                    .caps()
                    .map(|caps| (caps_are_gpu_memory(caps), caps_dimensions(caps)))
                    .unwrap_or((false, None));
                // Counted as it is taken delivery of, as the GTK tail's probe does; its decoder-exit
                // time and capture stamp go into its presentation feedback.
                let facts = books.frame(now, pts_ns, zero_copy, dims);
                let stamp = FrameStamp {
                    decoded_ns: facts
                        .decoded_at
                        .map(super::wayland_present::instant_to_monotonic_ns),
                    capture_ntp64: facts.capture_ntp64,
                };
                match presenter.present(sample, stamp) {
                    Ok(Outcome::Presented | Outcome::NoRoom | Outcome::Retired) => {
                        Ok(gst::FlowSuccess::Ok)
                    }
                    Err(PresentError::Unsupported(reason)) => {
                        if !unsupported_reported.swap(true, Ordering::SeqCst) {
                            crate::log_line!("photon-gstreamer: FATAL {reason}");
                            let codec = decoder_codec_label(sink.upcast_ref());
                            let _ = fatal_tx.send(FatalReason::DecodeUnsupported { codec, reason });
                        }
                        Err(gst::FlowError::NotSupported)
                    }
                    Err(PresentError::Failed(message)) => {
                        let count = failures.fetch_add(1, Ordering::Relaxed) + 1;
                        if count == 1 || count.is_multiple_of(600) {
                            crate::log_line!(
                                "photon-gstreamer: a frame could not be presented on the Wayland \
                                 subsurface ({count} so far): {message}"
                            );
                        }
                        Ok(gst::FlowSuccess::Ok)
                    }
                }
            })
            .build(),
    );
    Ok(vec![capsfilter, sink.upcast()])
}

/// The GTK shell's tail: `capsfilter -> gtk4paintablesink`, the books closed in a pad probe on
/// the sink's sink pad.
fn attach_paintable_tail(books: FrameBooks) -> anyhow::Result<Vec<gst::Element>> {
    let capsfilter = gst::ElementFactory::make("capsfilter")
        .name("decoded-video-caps")
        .property("caps", decoded_video_caps())
        .build()?;
    let sink = gst::ElementFactory::make(PAINTABLE_SINK)
        .name("video-sink")
        // Present on arrival, as the Apple appsink does. A clocked sink here held each frame for the
        // playout delay while the latest-wins queue above it (2 buffers) discarded everything that
        // arrived meanwhile, so the window ran at about 1/delay: 7.5 fps at a 133 ms delay against a
        // steady 60 fps decode, recovering only as the delay ramped down (owner play test,
        // 2026-11-14). `PHOTON_VIDEO_SINK_SYNC=1` restores the clocked sink for comparison.
        // Trade-off, same as Apple: the audio sink stays clocked, so video can lead audio by up to
        // the audio sink's latency. For interactive streaming the lower video latency wins.
        .property("sync", video_sink_sync())
        .build()?;
    publish_video_sink(&sink);

    let sink_pad = sink
        .static_pad("sink")
        .ok_or_else(|| anyhow::anyhow!("gtk4paintablesink has no sink pad"))?;
    sink_pad.add_probe(gst::PadProbeType::BUFFER, move |pad, info| {
        let Some(buffer) = info.buffer() else {
            return gst::PadProbeReturn::Ok;
        };
        let now = Instant::now();
        let pts_ns = buffer.pts().map(|pts| pts.nseconds());
        // Zero-copy accounting. A buffer carrying DMABuf or GL memory is imported by the sink as a
        // texture; anything else is in system memory and the sink uploads it, which is exactly the
        // full-frame CPU pass the gate counts.
        let caps = pad.current_caps();
        let zero_copy = caps.as_ref().is_some_and(|caps| caps_are_gpu_memory(caps));
        let dims = caps.as_ref().and_then(|caps| caps_dimensions(caps));
        books.frame(now, pts_ns, zero_copy, dims);
        gst::PadProbeReturn::Ok
    });

    Ok(vec![capsfilter, sink])
}

/// The Wayland tail's scanout series: `wp_presentation_feedback` for each frame's commit, into
/// the same places Apple's `CAMetalDrawable.presentedTime` observer feeds: the playout
/// controller's scanout cadence, the latency instrument's scanout series and first frame,
/// glass-to-glass, and the presented-interval and stale-drop metrics.
struct WaylandScanout {
    latency: Option<Arc<Mutex<LatencyInstrument>>>,
    present_health: Option<PresentHealth>,
    telemetry: Option<CandidateTelemetry>,
    previous_ns: Mutex<Option<u64>>,
    /// `(CLOCK_MONOTONIC ns, Unix ns)` read together once: scanout times onto the wall clock for
    /// glass-to-glass, through one anchor rather than two clock reads per frame.
    anchor: (u64, u64),
}

impl WaylandScanout {
    fn new(shared: Option<&Arc<TailShared>>, telemetry: Option<CandidateTelemetry>) -> Self {
        WaylandScanout {
            latency: shared.map(|shared| Arc::clone(&shared.latency)),
            present_health: shared.map(|shared| shared.present_health.clone()),
            telemetry,
            previous_ns: Mutex::new(None),
            anchor: (
                super::wayland_present::monotonic_now_ns(),
                crate::media_shared::latency::unix_nanos_now(),
            ),
        }
    }
}

impl super::wayland_present::PresentHooks for WaylandScanout {
    fn presented(&self, presented: super::wayland_present::Presented) {
        let source = crate::media_candidate::MeasurementSource::PresentationAdapter;
        let interval_ms = self.previous_ns.lock().ok().and_then(|mut previous| {
            previous
                .replace(presented.presented_ns)
                .map(|previous| presented.presented_ns.saturating_sub(previous) as f64 / 1e6)
                .filter(|interval| *interval > 0.0)
        });
        if let Some(interval_ms) = interval_ms {
            // The playout controller adapts on this, not on submit cadence.
            if let Some(health) = &self.present_health {
                health.record_scanout_interval(interval_ms);
            }
            if let Some(telemetry) = &self.telemetry {
                telemetry.metric(MetricName::PresentIntervalMs, source, interval_ms);
            }
        }
        // Glass-to-glass, in one time base (see `anchor`); only with the monotonic presentation
        // clock, which is what the anchor reads.
        let g2g_ms = presented
            .monotonic
            .then_some(presented.stamp.capture_ntp64)
            .flatten()
            .and_then(crate::media_shared::latency::ntp64_to_unix_nanos)
            .map(|capture_unix_ns| {
                let (anchor_mono, anchor_unix) = self.anchor;
                let scanout_unix_ns = i128::from(anchor_unix) + i128::from(presented.presented_ns)
                    - i128::from(anchor_mono);
                (scanout_unix_ns - i128::from(capture_unix_ns)) as f64 / 1e6
            });
        if let Some(latency) = &self.latency {
            if let Ok(mut instrument) = latency.lock() {
                let age = if presented.monotonic {
                    crate::timing::Duration::from_nanos(
                        super::wayland_present::monotonic_now_ns()
                            .saturating_sub(presented.presented_ns),
                    )
                } else {
                    crate::timing::Duration::ZERO
                };
                instrument.on_scanout(presented.presented_ns as f64 / 1e9, age);
                if let Some(g2g_ms) = g2g_ms {
                    instrument.record_glass_to_glass(g2g_ms);
                }
            }
        }
        if let Some(telemetry) = &self.telemetry {
            // Negative values can only mean sender/receiver clock skew; never a percentile input.
            if let Some(g2g_ms) = g2g_ms.filter(|value| *value >= 0.0) {
                telemetry.metric(MetricName::GlassToGlassMs, source, g2g_ms);
            }
        }
    }

    fn discarded(&self) {
        // Replaced before it reached the panel: work submitted that never showed. It breaks the
        // interval chain, as a skipped drawable does on Apple.
        if let Ok(mut previous) = self.previous_ns.lock() {
            *previous = None;
        }
        if let Some(latency) = &self.latency {
            if let Ok(mut instrument) = latency.lock() {
                instrument.on_scanout(0.0, crate::timing::Duration::ZERO);
            }
        }
        if let Some(telemetry) = &self.telemetry {
            telemetry.metric(
                MetricName::StaleFrameDrops,
                crate::media_candidate::MeasurementSource::PresentationAdapter,
                1.0,
            );
        }
    }
}

/// The codec the session's decoder takes, for a terminal failure's `codec`: read off the
/// `video-decoder` element's sink caps in the tail's pipeline.
fn decoder_codec_label(sink: &gst::Element) -> String {
    let caps_name = sink
        .parent()
        .and_then(|parent| parent.downcast::<gst::Bin>().ok())
        .and_then(|bin| bin.by_name("video-decoder"))
        .and_then(|decoder| decoder.static_pad("sink"))
        .and_then(|pad| pad.current_caps())
        .and_then(|caps| caps.structure(0).map(|s| s.name().to_string()));
    match caps_name.as_deref() {
        Some("video/x-h264") => VideoCodec::H264.label().to_owned(),
        Some("video/x-h265") => VideoCodec::H265.label().to_owned(),
        Some("video/x-av1") => VideoCodec::Av1.label().to_owned(),
        Some(other) => other.to_owned(),
        None => "video".to_owned(),
    }
}

/// Whether these caps describe memory the sink can import as a texture rather than upload.
fn caps_are_gpu_memory(caps: &gst::CapsRef) -> bool {
    caps.iter_with_features().any(|(_, features)| {
        features.contains("memory:DMABuf") || features.contains("memory:GLMemory")
    })
}

fn caps_dimensions(caps: &gst::CapsRef) -> Option<(u32, u32)> {
    let structure = caps.structure(0)?;
    let width = structure.get::<i32>("width").ok()?;
    let height = structure.get::<i32>("height").ok()?;
    Some((u32::try_from(width).ok()?, u32::try_from(height).ok()?))
}

// --- audio -----------------------------------------------------------------------------------

/// PulseAudio where it is available, PipeWire otherwise. Ordered on evidence, and on who owns
/// the ring (#217).
///
/// This used to prefer `pipewiresink`, on the reasoning that it removes a compatibility layer.
/// Two things say otherwise:
///
/// 1. **`pipewiresink` is not a `GstAudioBaseSink`.** It derives `GstBaseSink` and carries
///    neither `buffer-time` nor `latency-time`, so it is the one sink in this codebase whose ring
///    depth the [`crate::delay_budget`] cannot program. Preferring it would mean the default
///    Linux playback path silently keeps a delay term nobody owns — exactly the defect #209/#217
///    exist to remove. `pulsesink` *is* a `GstAudioBaseSink` and takes both.
/// 2. **`pipewiresink` has never been exercised live here.** The only image the Linux client is
///    built and run in has no PipeWire GStreamer elements at all
///    (`docs/evidence/ncr-08-linux-2026-09-03.md`: `pipewiresink MISSING`, `pulsesink FOUND`;
///    `shells/linux/README.md` says the same). Every recorded Linux audio run is a `pulsesink`
///    run, so this order also matches the only configuration anyone has measured.
///
/// PulseAudio's API is routed through PipeWire by Fedora and every current desktop distribution,
/// so `pulsesink` is a working, native-quality path on a PipeWire host rather than a fallback to
/// an older sound server. `pipewiresink` stays the answer where `pulsesink` genuinely is not
/// installed, and #222 tracks owning the ring terms there.
///
/// The *source* order is deliberately unchanged: a capture element has no ring terms for the
/// budget to own, so none of the reasoning above applies to it and flipping it too would be a
/// change with no evidence behind it.
fn audio_sink_factory() -> Option<&'static str> {
    static RESOLVED: OnceLock<Option<&'static str>> = OnceLock::new();
    *RESOLVED.get_or_init(|| {
        ["pulsesink", "pipewiresink"]
            .into_iter()
            .find(|factory| gst::ElementFactory::find(factory).is_some())
    })
}

/// See [`audio_sink_factory`] for why this order is the opposite one and stays that way.
fn audio_source_factory() -> Option<&'static str> {
    static RESOLVED: OnceLock<Option<&'static str>> = OnceLock::new();
    *RESOLVED.get_or_init(|| {
        ["pipewiresrc", "pulsesrc"]
            .into_iter()
            .find(|factory| gst::ElementFactory::find(factory).is_some())
    })
}

/// The property each backend names a device with. PipeWire selects by object path, PulseAudio by
/// sink/source name; both are stable across a re-plug, which is why neither is an index.
fn device_property(factory: &str) -> &'static str {
    if factory.starts_with("pipewire") {
        "target-object"
    } else {
        "device"
    }
}

/// Build the host->client audio sink at the given depths, optionally pinned to one output device.
///
/// `buffer-time` and `latency-time` come from the [`crate::delay_budget`], symmetrically with
/// Apple (#209/#217). `pulsesink` — the sink [`audio_sink_factory`] prefers, and the only one any
/// recorded Linux run has used — is a `GstAudioBaseSink` and carries both as `Integer64`
/// microseconds, with the same 200 ms / 10 ms defaults this client never chose.
///
/// `pipewiresink` is **not** a `GstAudioBaseSink`: it derives `GstBaseSink` and has neither
/// property. So the terms are set through `find_property`, and a skip is reported loudly rather
/// than passed over — a sink whose ring the budget cannot reach is a delay term nobody owns,
/// which is the whole defect #217 exists to remove, and it has to be visible in the log rather
/// than inferred from an absence. #222 tracks closing that gap.
///
/// `provide-clock=false` for the same reason as on Apple: both pipelines are pinned to one shared
/// `GstSystemClock`, so this sink's clock would never be selected, and offering one at all means
/// removing the sink posts `CLOCK_LOST` for a clock nothing was using.
pub(crate) fn build_audio_sink(
    device_uid: Option<&str>,
    depths: &AudioDepths,
) -> anyhow::Result<gst::Element> {
    let factory = audio_sink_factory()
        .ok_or_else(|| anyhow::anyhow!("no PulseAudio or PipeWire sink is available"))?;
    let sink = gst::ElementFactory::make(factory)
        // Stable name: the old sink is removed before the new one is added, so reusing it is safe,
        // and it keeps `pipeline.by_name("audio-sink")` meaning the current sink.
        .name("audio-sink")
        .property("sync", depths.sink_sync)
        .property("provide-clock", false)
        .build()?;
    let mut unprogrammed: Vec<&str> = Vec::new();
    for (property, microseconds) in [
        ("buffer-time", depths.sink_buffer_time_us),
        ("latency-time", depths.sink_latency_time_us),
    ] {
        if sink.find_property(property).is_some() {
            sink.set_property(property, microseconds as i64);
        } else {
            unprogrammed.push(property);
        }
    }
    if !unprogrammed.is_empty() {
        warn_unprogrammed_ring_terms(factory, &unprogrammed);
    }
    // Nullable: null is "no preference", i.e. the system default.
    sink.set_property(device_property(factory), device_uid);
    Ok(sink)
}

/// Say — once per process, not once per sink build — that this platform sink will not take a term
/// the [`crate::delay_budget`] answered with.
///
/// Once, because an output-device change rebuilds the sink and a line per swap trains the reader
/// to skip it. Loudly, because the alternative is precisely what #217 found: a delay term that is
/// real, unowned, and invisible.
fn warn_unprogrammed_ring_terms(factory: &str, unprogrammed: &[&str]) {
    static WARNED: OnceLock<()> = OnceLock::new();
    WARNED.get_or_init(|| {
        crate::log_line!(
            "photon-gstreamer: WARNING {factory} is not a GstAudioBaseSink and does not carry \
             {}; the delay budget cannot program that much of the audio ring, so it is delay \
             nobody owns and the photon-audio line reports the term as `-`. Installing \
             `pulsesink` avoids it; see #222.",
            unprogrammed.join(" or "),
        );
    });
}

/// The capture element the microphone send branch is built on.
pub(crate) fn build_microphone_source() -> anyhow::Result<gst::Element> {
    let factory = audio_source_factory()
        .ok_or_else(|| anyhow::anyhow!("no PipeWire or PulseAudio source is available"))?;
    Ok(gst::ElementFactory::make(factory)
        .name("microphone-source")
        .build()?)
}

/// Point the microphone source at one capture device.
pub(crate) fn set_microphone_device(source: &gst::Element, device_id: &str) {
    let factory = source.factory().map(|factory| factory.name());
    let property = factory.as_deref().map(device_property).unwrap_or("device");
    source.set_property(property, device_id);
}

/// GStreamer device-provider class for one half of the audio path. Both the PipeWire and the
/// PulseAudio providers register under these.
pub(crate) fn audio_device_class(direction: AudioDirection) -> &'static str {
    match direction {
        AudioDirection::Output => "Audio/Sink",
        AudioDirection::Input => "Audio/Source",
    }
}

/// The stable identifier a device is selected by later.
///
/// Neither Linux provider publishes Apple's `unique-id`. PipeWire's provider publishes
/// `object.path`/`node.name` and PulseAudio's publishes the sink/source name under
/// `device.string` — those are exactly the values [`device_property`] accepts, so the id a picker
/// shows and the id the element takes cannot drift apart.
pub(crate) fn audio_device_uid(properties: &gst::Structure) -> Option<String> {
    for key in ["node.name", "object.path", "device.string", "unique-id"] {
        if let Ok(value) = properties.get::<String>(key) {
            if !value.is_empty() {
                return Some(value);
            }
        }
    }
    None
}

// --- runtime ---------------------------------------------------------------------------------

/// Nothing to publish: a Linux build uses the GStreamer its environment gives it. The Flatpak
/// bundles a curated one and points `GST_PLUGIN_*` at it from its manifest; any other build uses the
/// distribution's, through the normal system plugin path. Setting those variables from inside the
/// process would only be able to *break* either.
pub(crate) fn configure_plugin_environment() {}

/// Describe the GStreamer runtime that actually loaded, for the evidence record (MED-23).
pub(crate) fn observed_dependency_revision() -> String {
    let mut parts = vec![gst::version_string().to_string()];
    let decoder = preferred_decoder(VideoCodec::H264);
    for element in ["webrtcbin", "nicesrc", "gtk4paintablesink"]
        .into_iter()
        .chain(decoder)
    {
        if let Some(plugin) =
            gst::ElementFactory::find(element).and_then(|factory| factory.plugin())
        {
            parts.push(format!("{}-{}", plugin.plugin_name(), plugin.version()));
        }
    }
    parts.join("+")
}

/// Describe the presentation path this candidate will take, from the elements it resolved.
pub(crate) fn observed_presentation_path(surface: NativeSurfaceKind) -> String {
    let decoder = match preferred_decoder(VideoCodec::H264) {
        Some(factory) => gst::ElementFactory::find(factory)
            .map(|factory| {
                format!(
                    "{} ({})",
                    factory.name(),
                    factory
                        .metadata(gst::ELEMENT_METADATA_LONGNAME)
                        .unwrap_or("unknown")
                )
            })
            .unwrap_or_else(|| factory.to_string()),
        None => "no hardware decoder".into(),
    };
    // The factory resolving says only that the plugin loaded. Say which situation this is, so an
    // evidence record cannot claim a decoder the machine could not run.
    let decoder = if hardware_decode_available() {
        decoder
    } else {
        format!("{decoder}, no hardware decode available")
    };
    match surface {
        // Which Wayland surface it is (the GPUI shell's subsurface, or the GTK shell's window) is
        // decided at attach, from the handle; both are named.
        NativeSurfaceKind::Wayland => format!(
            "{decoder} -> DMA_DRM dmabuf -> zwp_linux_dmabuf_v1 wl_subsurface (GPUI shell), or \
             gtk4paintablesink (DMABuf/GLMemory import) -> GdkPaintable (GTK shell)"
        ),
        NativeSurfaceKind::Headless => {
            format!("{decoder} -> gtk4paintablesink (DMABuf/GLMemory import) -> GdkPaintable")
        }
        other => format!("{decoder} -> unsupported surface {other:?}"),
    }
}

/// Attach the engine to a Linux presentation surface.
///
/// A `Wayland` surface whose handle resolves to the GPUI shell's
/// [`WaylandSurfaceTarget`] gets the Wayland tail. Any other `Wayland` handle (the GTK shell's
/// `GdkSurface*`, which the engine never dereferences) and `Headless` get `gtk4paintablesink`,
/// whose target is the `GdkPaintable` the engine publishes through [`set_video_sink_observer`];
/// `Headless` is accepted for the same reason the Apple adapter accepts it — so the conformance
/// harness can drive a full session with nothing on screen. That tail's element is checked here,
/// not at init, so the GPUI shell needs no GTK plugin.
pub(crate) fn start_session(
    connect_url: String,
    surface: crate::media_candidate::NativeSurface,
    observer: Arc<dyn SessionObserver>,
    telemetry: CandidateTelemetry,
    config: crate::media_candidate::CandidateConfig,
    reattach: bool,
    terms: super::SessionTerms,
) -> Result<InteractiveSession, CandidateFailure> {
    let wayland = match surface.kind {
        NativeSurfaceKind::Wayland => WaylandSurfaceTarget::resolve(surface.handle),
        _ => None,
    };
    match (surface.kind, wayland) {
        (NativeSurfaceKind::Wayland, Some(target)) => {
            // The decoder must be on the compositor's GPU: ask it which that is, before the
            // video branch chooses its decoder ([`choose_decoder_with`]).
            let render_node = super::wayland_present::compositor_render_node(&target);
            crate::log_line!(
                "photon-gstreamer: the compositor draws on {}",
                render_node
                    .as_deref()
                    .unwrap_or("an unreported render node")
            );
            *COMPOSITOR_RENDER_NODE
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = render_node;
            WAYLAND_TAIL_ACTIVE.store(true, Ordering::Relaxed);
            InteractiveSession::start_instrumented(
                connect_url,
                WaylandSink(target),
                observer,
                Some(telemetry),
                config,
                reattach,
                terms,
            )
            .map_err(|error| CandidateFailure::Media(error.to_string()))
        }
        (NativeSurfaceKind::Wayland | NativeSurfaceKind::Headless, _) => {
            if gst::ElementFactory::find(PAINTABLE_SINK).is_none() {
                engine_log(LogLevel::Error, unusable_engine(Some(PAINTABLE_SINK)));
                return Err(CandidateFailure::Unavailable(format!(
                    "required GStreamer element '{PAINTABLE_SINK}' is unavailable: the GTK \
                     shell's video tail needs gst-plugins-rs's gtk4 plugin"
                )));
            }
            WAYLAND_TAIL_ACTIVE.store(false, Ordering::Relaxed);
            InteractiveSession::start_instrumented(
                connect_url,
                PaintableSink,
                observer,
                Some(telemetry),
                config,
                reattach,
                terms,
            )
            .map_err(|error| CandidateFailure::Media(error.to_string()))
        }
        other => Err(CandidateFailure::Contract(format!(
            "the Linux GStreamer engine cannot attach a {other:?} surface"
        ))),
    }
}

/// Apple-only today. Neither Linux tail can swap its target mid-session: `PaintableSink` presents
/// through a `gtk4paintablesink` element inside the GStreamer pipeline itself (bound to the GTK
/// widget when the branch is built), and the Wayland tail's presenter holds its connection on the
/// target it was started with. A runtime rebind here would need an in-pipeline element replacement
/// (the same shape as the audio output device swap), which is real future work. The GPUI shell
/// never needs one: its target keeps its handle across resizes (the picture follows the region it
/// writes into the target), and a new player gets a new target.
pub(crate) fn rebind_presentation_surface(
    _pacer: &PresentPacer,
    _surface: &crate::media_candidate::NativeSurface,
) -> Result<(), CandidateFailure> {
    Err(CandidateFailure::Contract(
        "presentation surface rebind is not implemented on the Linux GStreamer engine yet".into(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A missing AV1 depayloader makes AV1 *unsupported*, not the whole engine unstartable.
    ///
    /// This is the product bug the split exists to fix: `rtpav1depay` ships in `gst-plugins-rs`,
    /// Fedora packages no such element, and requiring it at init meant a Fedora machine could not
    /// play H.264 either. The predicate is injected because there is no way to uninstall a plugin
    /// from inside a test on a machine that has one.
    #[test]
    fn a_missing_av1_depayloader_makes_av1_unsupported_not_the_engine_unstartable() {
        let without_av1 = |element: &str| element != "rtpav1depay";

        let missing = missing_codec_elements_with(VideoCodec::Av1, without_av1);
        assert_eq!(
            missing,
            vec!["rtpav1depay"],
            "the missing element must be named, so a log can say what to install"
        );

        // The transport core is untouched by AV1's absence: nothing in the required list is an
        // AV1 element any more, so init has nothing to refuse over.
        for element in REQUIRED_ELEMENTS {
            assert!(
                without_av1(element),
                "{element} is in the required list and would abort init over an AV1 codec element"
            );
        }

        // And H.265, whose elements are present in this scenario, stays supported.
        assert!(
            missing_codec_elements_with(VideoCodec::H265, without_av1).is_empty(),
            "one codec's missing element must not take another down with it"
        );
    }

    /// The GTK shell's sink is required by its own tail only, so the GPUI shell (the Wayland tail)
    /// starts on a machine without the gtk4 plugin; and the tail labels follow the session's tail.
    #[test]
    fn the_gtk_sink_is_required_only_by_its_own_tail() {
        assert!(!REQUIRED_ELEMENTS.contains(&PAINTABLE_SINK));
        assert!(!REQUIRED_ELEMENTS.contains(&"appsink"));
    }

    /// The baseline is still non-negotiable: a missing *transport* element fails init.
    ///
    /// The split must not become "nothing is required". Everything left in `REQUIRED_ELEMENTS` is
    /// something without which there is no session at all, and H.264 is in there because it is the
    /// profile every Quasar fallback lands on.
    #[test]
    fn a_missing_transport_element_still_fails_initialization() {
        for element in [
            "webrtcbin",
            "nicesrc",
            "rtpbin",
            "rtph264depay",
            "h264parse",
        ] {
            assert!(
                REQUIRED_ELEMENTS.contains(&element),
                "{element} must stay required: without it there is no session to have a codec for"
            );
        }

        // The optional sets and the required list are disjoint, so a codec element can never
        // silently become an init requirement again.
        for (codec, elements) in CODEC_ELEMENTS {
            for element in elements {
                assert!(
                    !REQUIRED_ELEMENTS.contains(element),
                    "{element} is optional for {codec:?} but also required, so its absence would \
                     still abort init"
                );
            }
        }
    }

    /// Only H.265 and AV1 are optional. H.264 has no optional element set at all, so it cannot be
    /// gated out by this mechanism.
    #[test]
    fn h264_is_not_an_optional_codec() {
        assert!(
            missing_codec_elements_with(VideoCodec::H264, |_| false).is_empty(),
            "H.264 must have no optional element set; it is the baseline, checked at init"
        );
    }

    #[test]
    fn every_codec_has_both_a_hardware_and_a_software_decoder_list() {
        for codec in [VideoCodec::H264, VideoCodec::H265, VideoCodec::Av1] {
            assert!(
                !hardware_decoders(codec).is_empty(),
                "{codec:?} has no hardware decoder candidates"
            );
            assert!(
                !software_decoders(codec).is_empty(),
                "{codec:?} has no software decoder list, so a refusal could not name what it found"
            );
        }
    }

    #[test]
    fn the_hardware_decoder_lists_never_contain_a_software_decoder() {
        for codec in [VideoCodec::H264, VideoCodec::H265, VideoCodec::Av1] {
            for factory in hardware_decoders(codec) {
                assert!(
                    !factory.starts_with("avdec_") && !factory.starts_with("dav1d"),
                    "{factory} is a software decoder and must never be selectable for {codec:?}"
                );
            }
        }
    }

    #[test]
    fn the_health_window_opens_on_the_first_frame_and_reports_after_a_second() {
        let base = Instant::now();
        let at = |ms: u64| base + crate::timing::Duration::from_millis(ms);
        let mut window = VideoHealthWindow::default();
        // The first frame opens the window against the decoder count it sees then.
        assert!(window.frame(at(0), None, None, 10, 0).is_none());
        // 59 frames 15 ms apart, then one 60 ms gap, all inside the first second (t = 945 ms).
        let mut decoded = 10;
        let mut t = 0;
        for _ in 0..59 {
            t += 15;
            decoded += 1;
            assert!(window
                .frame(at(t), Some(15.0), Some(5.0), decoded, 0)
                .is_none());
        }
        t += 60;
        decoded += 1;
        assert!(window
            .frame(at(t), Some(60.0), Some(9.0), decoded, 0)
            .is_none());
        // The frame at/after 1 s closes the window and is counted in it.
        t = 1000;
        decoded += 1;
        let line = window
            .frame(at(t), Some(15.0), Some(5.0), decoded, 0)
            .expect("a second has passed");
        assert!(line.contains("window_s=1.00"), "{line}");
        assert!(line.contains("sink_fps=61.0"), "{line}");
        assert!(line.contains("decoded_fps=61.0"), "{line}");
        assert!(line.contains("gaps_gt25ms=1 gaps_gt50ms=1"), "{line}");
        assert!(line.contains("decode_to_sink_max_ms=9.0"), "{line}");
        // The next window starts empty.
        let next = window.frame(at(1500), None, None, decoded, 0);
        assert!(next.is_none());
    }

    #[test]
    fn a_window_with_no_samples_prints_dashes_not_zeros() {
        let base = Instant::now();
        let mut window = VideoHealthWindow::default();
        assert!(window.frame(base, None, None, 0, 0).is_none());
        let line = window
            .frame(
                base + crate::timing::Duration::from_millis(2500),
                None,
                None,
                3,
                2,
            )
            .expect("long window still reports");
        assert!(line.contains("window_s=2.50"), "{line}");
        assert!(
            line.contains("interval_mean_ms=- interval_max_ms=-"),
            "{line}"
        );
        assert!(
            line.contains("decode_to_sink_mean_ms=- decode_to_sink_max_ms=-"),
            "{line}"
        );
        assert!(line.contains("cpu_copies=2"), "{line}");
    }

    #[test]
    fn the_video_sink_presents_on_arrival_unless_sync_is_asked_for() {
        assert!(!sync_requested(None));
        assert!(!sync_requested(Some("")));
        assert!(!sync_requested(Some("0")));
        assert!(!sync_requested(Some("false")));
        assert!(sync_requested(Some("1")));
        assert!(sync_requested(Some(" TRUE ")));
        assert!(sync_requested(Some("on")));
    }

    #[test]
    fn the_nvidia_family_is_preferred_over_va_for_every_codec() {
        for codec in [VideoCodec::H264, VideoCodec::H265, VideoCodec::Av1] {
            let candidates = hardware_decoders(codec);
            let first_va = candidates.iter().position(|f| f.starts_with("va"));
            let last_nv = candidates.iter().rposition(|f| f.starts_with("nv"));
            if let (Some(first_va), Some(last_nv)) = (first_va, last_nv) {
                assert!(
                    last_nv < first_va,
                    "{codec:?}: nvcodec must be tried before va, got {candidates:?}"
                );
            }
        }
    }

    fn va(factory: &str, device: &str) -> VaDecoder {
        VaDecoder {
            factory: factory.into(),
            device: Some(device.into()),
        }
    }

    fn wayland(node: Option<&str>) -> DecodeTail {
        DecodeTail::Wayland {
            render_node: node.map(str::to_owned),
        }
    }

    /// A hybrid laptop in the Flatpak: GL.nvidia makes nvcodec available, Intel's VA is on
    /// renderD128 and the compositor draws on it.
    fn hybrid(_: VideoCodec) -> Vec<VaDecoder> {
        vec![va("vah264dec", "/dev/dri/renderD128")]
    }

    #[test]
    fn the_wayland_tail_takes_va_even_when_nvcodec_is_installed() {
        let everything = |_: &str| true;
        let choice = choose_decoder_with(
            VideoCodec::H264,
            &wayland(Some("/dev/dri/renderD128")),
            everything,
            hybrid,
        )
        .expect("VA is there");
        assert_eq!(choice.factory, "vah264dec");
        assert_eq!(choice.off_device, None);
        // Unreported device: still VA, with nothing to warn about.
        let choice =
            choose_decoder_with(VideoCodec::H264, &wayland(None), everything, hybrid).unwrap();
        assert_eq!(choice.factory, "vah264dec");
        assert_eq!(choice.off_device, None);
    }

    #[test]
    fn the_paintable_tail_keeps_nvidia_first() {
        let choice = choose_decoder_with(
            VideoCodec::H264,
            &DecodeTail::Paintable,
            |_| true,
            |_| panic!("the paintable tail does not enumerate VA devices"),
        )
        .unwrap();
        assert_eq!(choice.factory, "nvh264dec");
        let va_only = |factory: &str| factory.starts_with("va");
        let choice = choose_decoder_with(
            VideoCodec::H264,
            &DecodeTail::Paintable,
            va_only,
            |_| vec![],
        )
        .unwrap();
        assert_eq!(choice.factory, "vah264dec");
    }

    #[test]
    fn the_wayland_tail_picks_the_va_device_the_compositor_draws_on() {
        let two_gpus = |_: VideoCodec| {
            vec![
                va("vah265dec", "/dev/dri/renderD128"),
                va("varenderD129h265dec", "/dev/dri/renderD129"),
            ]
        };
        let choice = choose_decoder_with(
            VideoCodec::H265,
            &wayland(Some("/dev/dri/renderD129")),
            |_| true,
            two_gpus,
        )
        .unwrap();
        assert_eq!(choice.factory, "varenderD129h265dec");
        assert_eq!(choice.off_device, None);
    }

    #[test]
    fn a_compositor_gpu_without_va_takes_another_gpus_va_and_says_so() {
        // The compositor on the NVIDIA GPU (no VA driver), Intel's VA on renderD128.
        let choice = choose_decoder_with(
            VideoCodec::H264,
            &wayland(Some("/dev/dri/renderD129")),
            |_| true,
            hybrid,
        )
        .unwrap();
        assert_eq!(choice.factory, "vah264dec");
        let warning = choice.off_device.expect("the mismatch is logged");
        assert!(warning.contains("/dev/dri/renderD129"), "{warning}");
        assert!(warning.contains("/dev/dri/renderD128"), "{warning}");
    }

    #[test]
    fn the_wayland_tail_without_va_fails_by_name_and_never_takes_nvcodec_or_software() {
        let nvidia_and_software =
            |factory: &str| factory.starts_with("nv") || factory.starts_with("avdec_");
        let error = choose_decoder_with(
            VideoCodec::H264,
            &wayland(Some("/dev/dri/renderD128")),
            nvidia_and_software,
            |_| vec![],
        )
        .expect_err("no VA decoder: no session");
        for needed in [
            "vah264dec",
            "/dev/dri/renderD128",
            "nvh264dec",
            "nvcodec cannot export",
            "avdec_h264 is installed and was refused",
        ] {
            assert!(
                error.contains(needed),
                "the refusal must name {needed}: {error}"
            );
        }
    }

    /// The capability probe follows the tail's decoder rule: on the Wayland tail a machine with
    /// only nvcodec advertises nothing and nvcodec is never probed; the paintable probes NVIDIA.
    #[test]
    fn the_wayland_probe_advertises_only_what_va_decodes() {
        let probed = std::cell::RefCell::new(Vec::new());
        let decodes = |codec: VideoCodec, factory: &str| {
            probed.borrow_mut().push((codec, factory.to_owned()));
            true
        };
        let nvidia_only = |factory: &str| factory.starts_with("nv");
        let none_missing = |_: VideoCodec| Vec::new();
        let wayland = wayland(Some("/dev/dri/renderD128"));
        let support = probed_codecs_with(&wayland, nvidia_only, |_| vec![], none_missing, decodes);
        assert_eq!(support, [false, false, false]);
        assert!(
            probed.borrow().is_empty(),
            "nvcodec was probed: {:?}",
            probed.borrow()
        );

        // Intel VA for H.264 and H.265 only (no AV1), nvcodec for all three.
        let intel = |codec: VideoCodec| match codec {
            VideoCodec::Av1 => vec![],
            codec => vec![va(
                &format!("va{}", va_decoder_suffix(codec)),
                "/dev/dri/renderD128",
            )],
        };
        let everything = |_: &str| true;
        let support = probed_codecs_with(&wayland, everything, intel, none_missing, decodes);
        assert_eq!(support, [true, true, false], "AV1 only nvcodec decodes");
        assert_eq!(
            probed
                .borrow()
                .iter()
                .map(|(_, f)| f.as_str())
                .collect::<Vec<_>>(),
            ["vah264dec", "vah265dec"]
        );

        probed.borrow_mut().clear();
        let support = probed_codecs_with(
            &DecodeTail::Paintable,
            everything,
            |_| panic!("the paintable does not enumerate VA devices"),
            none_missing,
            decodes,
        );
        assert_eq!(support, [true, true, true]);
        assert_eq!(
            probed
                .borrow()
                .iter()
                .map(|(_, f)| f.as_str())
                .collect::<Vec<_>>(),
            ["nvh264dec", "nvh265dec", "nvav1dec"]
        );
    }

    /// A codec missing its depayloader is not probed on either tail.
    #[test]
    fn a_codec_missing_its_elements_is_not_probed() {
        let support = probed_codecs_with(
            &wayland(None),
            |_| true,
            hybrid,
            |codec| match codec {
                VideoCodec::H264 => vec![],
                _ => vec!["rtpav1depay"],
            },
            |_, factory| factory == "vah264dec",
        );
        assert_eq!(support, [true, false, false]);
    }

    #[test]
    fn va_decoder_suffixes_match_the_fixed_names() {
        for codec in [VideoCodec::H264, VideoCodec::H265, VideoCodec::Av1] {
            let plain = format!("va{}", va_decoder_suffix(codec));
            assert!(
                hardware_decoders(codec).contains(&plain.as_str()),
                "{plain} is not in {codec:?}'s list"
            );
        }
    }

    /// On this machine's registry (nothing to assert where no VA device is registered): every VA
    /// decoder found knows its render node, and the plain one comes first.
    #[test]
    fn registered_va_decoders_name_their_render_node() {
        let _ = crate::media_gstreamer::initialize_gstreamer();
        for codec in [VideoCodec::H264, VideoCodec::H265, VideoCodec::Av1] {
            let found = registered_va_decoders(codec);
            for decoder in &found {
                let device = decoder.device.as_deref().unwrap_or_default();
                assert!(device.starts_with("/dev/dri/"), "{decoder:?}");
            }
            let plain = format!("va{}", va_decoder_suffix(codec));
            if found.iter().any(|decoder| decoder.factory == plain) {
                assert_eq!(found[0].factory, plain);
            }
        }
    }

    /// Every render node here maps to itself, and every primary node to a render node.
    #[test]
    fn a_drm_device_maps_to_its_render_node() {
        use std::os::unix::fs::MetadataExt;
        let Ok(entries) = std::fs::read_dir("/dev/dri") else {
            return;
        };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let Ok(meta) = std::fs::metadata(entry.path()) else {
                continue;
            };
            let node = super::super::wayland_present::render_node_of(meta.rdev());
            if name.starts_with("renderD") {
                assert_eq!(node.as_deref(), Some(format!("/dev/dri/{name}").as_str()));
            } else if name.starts_with("card") {
                assert!(
                    node.is_some_and(|node| node.starts_with("/dev/dri/renderD")),
                    "{name}"
                );
            }
        }
    }

    #[test]
    fn a_dev_t_reads_in_either_width() {
        let dev: u64 = (226 << 8) | 128;
        assert_eq!(
            super::super::wayland_present::dev_t_from_bytes(&dev.to_ne_bytes()),
            Some(dev)
        );
        assert_eq!(
            super::super::wayland_present::dev_t_from_bytes(&(dev as u32).to_ne_bytes()),
            Some(dev)
        );
        assert_eq!(
            super::super::wayland_present::dev_t_from_bytes(&[1, 2, 3]),
            None
        );
    }

    #[test]
    fn a_missing_hardware_decoder_names_what_it_looked_for() {
        // The registry on a build host may or may not have a decoder; only the failure text is
        // asserted, and only when the failure is the one under test.
        let _ = crate::media_gstreamer::initialize_gstreamer();
        for codec in [VideoCodec::H264, VideoCodec::H265, VideoCodec::Av1] {
            if preferred_decoder(codec).is_some() {
                continue;
            }
            let error = make_video_decoder(codec).expect_err("no decoder means no element");
            let message = format!("{error:#}");
            assert!(
                message.contains("no hardware"),
                "the refusal must say hardware decode is missing: {message}"
            );
            for factory in hardware_decoders(codec) {
                assert!(
                    message.contains(factory),
                    "the refusal must name {factory}: {message}"
                );
            }
        }
    }

    /// Regression: the device-capability probe and the pipeline both bring GStreamer up, from
    /// different threads, and neither may wedge on the other.
    ///
    /// `initialize_gstreamer` prints `runtime_summary()` from inside its own `OnceLock`, and
    /// `runtime_summary` asks `preferred_decoder`. When `preferred_decoder` also called
    /// `initialize_gstreamer`, that re-entered a `Once` the same thread already held and blocked
    /// forever — a live gpu-test run sat there for two minutes and only a stack dump found it.
    ///
    /// Deliberately bounded rather than a plain `join()`: a regression here is a hang, and a test
    /// that hangs reports a CI timeout instead of naming the bug.
    #[test]
    fn bringing_the_runtime_up_from_two_threads_cannot_deadlock() {
        use crate::timing::Duration;
        use std::sync::mpsc;

        let (done_tx, done_rx) = mpsc::channel();
        for _ in 0..2 {
            let done_tx = done_tx.clone();
            std::thread::spawn(move || {
                let _ = crate::media_gstreamer::initialize_gstreamer();
                let _ = hardware_decode_support(2160);
                let _ = runtime_summary();
                let _ = done_tx.send(());
            });
        }
        drop(done_tx);
        for _ in 0..2 {
            done_rx
                .recv_timeout(Duration::from_secs(20))
                .expect("bringing the GStreamer runtime up must not block on itself");
        }
    }

    /// Every codec the report advertises must have been decoded (or, with no encoder installed, be
    /// declared by the VA driver), and the probe must agree with itself: a codec it says yes to is
    /// one whose decoder resolved *and* produced frames.
    ///
    /// On a host with hardware this decodes for real (gpu-test: `nvh264dec`, `nvh265dec`,
    /// `nvav1dec`); on one without, it asserts the negative direction, which is the direction that
    /// matters — a report must never claim a codec that was not exercised.
    #[test]
    fn the_report_advertises_only_codecs_that_actually_decoded() {
        let support = hardware_decode_support(2160);
        for (codec, advertised) in [
            (VideoCodec::H264, support.h264),
            (VideoCodec::H265, support.hevc),
            (VideoCodec::Av1, support.av1),
        ] {
            if advertised {
                assert!(
                    preferred_decoder(codec).is_some(),
                    "{codec:?} is advertised with no hardware decoder resolved"
                );
                assert!(
                    probe_decode(codec),
                    "{codec:?} is advertised but the decode probe does not agree"
                );
            }
        }
    }

    /// A codec with no hardware decoder is never advertised, whatever else is installed.
    #[test]
    fn a_codec_with_no_hardware_decoder_is_never_probed_as_supported() {
        // The registry does not exist until `gst_init` has run; `hardware_decode_support` brings it
        // up for itself, but `preferred_decoder` deliberately does not (see its doc comment).
        crate::media_gstreamer::initialize_gstreamer().expect("GStreamer initializes");
        for codec in [VideoCodec::H264, VideoCodec::H265, VideoCodec::Av1] {
            if preferred_decoder(codec).is_none() {
                assert!(
                    !probe_decode(codec),
                    "{codec:?} has no hardware decoder and must not probe as supported"
                );
            }
        }
    }

    /// Sink caps as the `va` plugin writes them: every profile the driver has for the codec in one
    /// list. An empty list leaves the field out.
    fn va_sink_caps(media: &str, profiles: &[&str]) -> gst::Caps {
        let mut caps = gst::Structure::builder(media)
            .field("width", gst::IntRange::new(1, 4096))
            .field("height", gst::IntRange::new(1, 4096))
            .field("alignment", "au")
            .build();
        if !profiles.is_empty() {
            caps.set("profile", gst::List::new(profiles.iter().copied()));
        }
        gst::Caps::builder_full().structure(caps).build()
    }

    /// With no encoder the VA driver's own list counts, and only with the profile a stream has. A
    /// decoder that is there for other profiles only is refused, and the reason names the profile.
    #[test]
    fn without_an_encoder_the_driver_must_list_the_streams_profile() {
        crate::media_gstreamer::initialize_gstreamer().expect("GStreamer initializes");
        for (codec, va, media, enough, lacking) in [
            (
                VideoCodec::H264,
                "vah264dec",
                "video/x-h264",
                &["constrained-baseline", "baseline", "main", "high"][..],
                &["constrained-baseline", "baseline", "main", "extended"][..],
            ),
            (
                VideoCodec::H265,
                "varenderD129h265dec",
                "video/x-h265",
                &["main", "main-intra", "main-still-picture", "main-10"][..],
                &["main-10", "main-10-intra", "main-444"][..],
            ),
            (
                VideoCodec::Av1,
                "vaav1dec",
                "video/x-av1",
                &["main"][..],
                &["high"][..],
            ),
        ] {
            let declares = |profiles: &[&str]| {
                driver_declares_decode(codec, va, Some(&va_sink_caps(media, profiles)))
            };
            assert_eq!(declares(enough), Ok(()), "{va}");
            let reason = declares(lacking).expect_err("the profile is not in the list");
            assert!(
                reason.contains(&format!(
                    "does not list the {} profile",
                    stream_profile(codec)
                )),
                "{reason}"
            );
            let reason = declares(&[]).expect_err("no profile field at all");
            assert!(reason.contains("is not assumed"), "{reason}");

            // A single profile is a plain string in caps, not a list.
            let single = gst::Caps::builder(media)
                .field("profile", stream_profile(codec))
                .build();
            assert_eq!(driver_declares_decode(codec, va, Some(&single)), Ok(()));
        }
    }

    /// The height that a decoder's caps allow is the one a 16:9 picture reaches in both directions.
    #[test]
    fn the_height_a_decoder_takes_is_limited_by_its_width_too() {
        crate::media_gstreamer::initialize_gstreamer().expect("GStreamer initializes");
        let codec = VideoCodec::H264;
        let sized = |profile: &str, width: i32, height: i32| {
            gst::Structure::builder("video/x-h264")
                .field("profile", profile)
                .field("width", gst::IntRange::new(1, width))
                .field("height", gst::IntRange::new(1, height))
                .build()
        };
        let caps_of = |structures: Vec<gst::Structure>| {
            structures
                .into_iter()
                .fold(gst::Caps::builder_full(), |caps, s| caps.structure(s))
                .build()
        };
        for (width, height, lines) in [
            (4096, 4096, 2304),
            (3840, 2160, 2160),
            (4096, 2160, 2160),
            (2048, 2048, 1152),
            (1920, 1088, 1080),
            (8192, 1080, 1080),
            (i32::MAX, i32::MAX, 1_207_959_551),
        ] {
            let caps = caps_of(vec![sized("high", width, height)]);
            assert_eq!(caps_max_height(codec, &caps), Some(lines), "{caps}");
        }

        // Only what the stream's profile gets counts, and of that the largest.
        let caps = caps_of(vec![sized("main", 8192, 8192), sized("high", 1920, 1080)]);
        assert_eq!(caps_max_height(codec, &caps), Some(1080), "{caps}");
        let caps = caps_of(vec![sized("high", 1920, 1080), sized("high", 3840, 2160)]);
        assert_eq!(caps_max_height(codec, &caps), Some(2160), "{caps}");

        // A fixed size is a size; no size, or another codec's, is no limit that is known.
        let fixed = gst::Caps::builder("video/x-h264")
            .field("width", 1280)
            .field("height", 720)
            .build();
        assert_eq!(caps_max_height(codec, &fixed), Some(720));
        let unsized_caps = gst::Caps::builder("video/x-h264").build();
        assert_eq!(caps_max_height(codec, &unsized_caps), None);
        let other = va_sink_caps("video/x-h265", &["main"]);
        assert_eq!(caps_max_height(codec, &other), None);

        // With nothing playable there is nothing to limit.
        assert_eq!(
            reported_height(&DecodeTail::Paintable, [false; 3], 2160),
            2160
        );
    }

    /// Nothing weaker than the VA driver's list is believed: not nvcodec's factory, not another
    /// codec's caps, not caps that say anything goes, not a missing factory.
    #[test]
    fn without_an_encoder_only_a_va_decoder_for_that_codec_is_believed() {
        crate::media_gstreamer::initialize_gstreamer().expect("GStreamer initializes");
        let caps = va_sink_caps("video/x-h264", &["main", "high"]);
        let codec = VideoCodec::H264;
        assert!(driver_declares_decode(codec, "vah264dec", Some(&caps)).is_ok());
        assert!(driver_declares_decode(codec, "nvh264dec", Some(&caps)).is_err());
        let other = va_sink_caps("video/x-h265", &["main", "high"]);
        assert!(driver_declares_decode(codec, "vah264dec", Some(&other)).is_err());
        let any = gst::Caps::new_any();
        assert!(driver_declares_decode(codec, "vah264dec", Some(&any)).is_err());
        assert!(driver_declares_decode(codec, "vah264dec", None).is_err());
    }

    /// The H.264 profile asked of the driver is the highest the Linux report offers, so the report
    /// never offers one the driver did not list.
    #[test]
    fn the_h264_profile_asked_for_is_the_highest_the_report_offers() {
        let report: serde_json::Value = serde_json::from_str(include_str!(
            "../../tests/fixtures/capability-report-linux.json"
        ))
        .expect("the golden report is JSON");
        let offered = report["capabilities"]["decode"]["h264"]["profiles"]
            .as_array()
            .expect("H.264 profiles");
        // Lowest to highest, as the report lists them.
        assert_eq!(
            offered.last().and_then(|profile| profile.as_str()),
            Some(stream_profile(VideoCodec::H264))
        );
    }

    /// The caps are those of the factory's sink side, and an element that is not installed has none.
    #[test]
    fn a_factorys_sink_caps_are_read_from_the_registry() {
        crate::media_gstreamer::initialize_gstreamer().expect("GStreamer initializes");
        let caps = decoder_sink_caps("rtph264depay").expect("rtph264depay is registered");
        assert!(
            caps.iter().all(|s| s.name() == "application/x-rtp"),
            "the sink side is RTP, the source side is H.264: {caps}"
        );
        let caps = decoder_sink_caps("h264parse").expect("h264parse is registered");
        assert!(
            caps.iter()
                .any(|s| s.name() == stream_media_type(VideoCodec::H264)),
            "{caps}"
        );
        assert!(decoder_sink_caps("no-such-element").is_none());
    }

    /// Every codec has an encoder the probe could take a sample from, so a decoder is normally
    /// proven and not only declared.
    #[test]
    fn every_codec_has_a_probe_encoder_list_that_could_produce_a_sample() {
        for codec in [VideoCodec::H264, VideoCodec::H265, VideoCodec::Av1] {
            assert!(
                !probe_encoders(codec).is_empty(),
                "{codec:?} has no encoder the probe could take a sample from, so its decoder \
                 could never be proven"
            );
        }
    }

    #[test]
    fn a_device_property_matches_its_backend() {
        assert_eq!(device_property("pipewiresink"), "target-object");
        assert_eq!(device_property("pipewiresrc"), "target-object");
        assert_eq!(device_property("pulsesink"), "device");
        assert_eq!(device_property("pulsesrc"), "device");
    }

    #[test]
    fn a_device_uid_prefers_the_stable_pipewire_and_pulse_names() {
        // `gst::Structure` is a GLib boxed type: building one needs the type system registered.
        crate::media_gstreamer::initialize_gstreamer().expect("GStreamer initializes");
        let pipewire = gst::Structure::builder("properties")
            .field("node.name", "alsa_output.pci-0000_00_1f.3.analog-stereo")
            .field("device.string", "0")
            .build();
        assert_eq!(
            audio_device_uid(&pipewire).as_deref(),
            Some("alsa_output.pci-0000_00_1f.3.analog-stereo")
        );
        let empty = gst::Structure::builder("properties").build();
        assert_eq!(audio_device_uid(&empty), None);
    }

    // --- #173: the frame clock as a scanout series ---------------------------------------------

    /// The ordinary case: consecutive frames with real presentation times make real intervals.
    #[test]
    fn consecutive_frames_make_an_interval_from_their_presentation_times() {
        let mut last = None;
        // The first frame has nothing to be differenced against.
        assert_eq!(presentation_interval_ms(&mut last, 10, 1_000_000), None);
        // 60 Hz: 16_667 µs later.
        let interval = presentation_interval_ms(&mut last, 11, 1_016_667).expect("an interval");
        assert!(
            (interval - 16.667).abs() < 0.001,
            "the interval is the difference of the two presentation times: {interval}"
        );
    }

    /// A compositor that reports nothing must not have its zero read as a timestamp — and must not
    /// leave a stale reading behind for the next real one to be differenced against.
    ///
    /// The second assertion is the one that matters. Skipping the zero alone would compute the
    /// interval from frame 10 to frame 12 as though nothing had happened in between, and on a
    /// backend that reports intermittently that difference is not an inter-frame interval at all.
    #[test]
    fn an_unreported_presentation_time_breaks_the_chain_rather_than_being_differenced() {
        let mut last = None;
        assert_eq!(presentation_interval_ms(&mut last, 10, 1_000_000), None);
        assert_eq!(
            presentation_interval_ms(&mut last, 11, 0),
            None,
            "zero is 'the compositor reported none', not a time"
        );
        assert_eq!(last, None, "and it must not leave an anchor behind");
        assert_eq!(
            presentation_interval_ms(&mut last, 12, 1_033_334),
            None,
            "the frame after a gap re-anchors; it does not span it"
        );
        // The chain is running again from frame 12.
        assert!(presentation_interval_ms(&mut last, 13, 1_050_001).is_some());
    }

    /// A hole in the shell's sweep — a frame whose timings never completed, or a sweep that fell
    /// behind GDK's short history — must not be differenced across.
    ///
    /// Without this the freeze rule would see a two- or three-frame span as a stall and re-inflate
    /// the receive buffer on a link where nothing went wrong.
    #[test]
    fn a_skipped_frame_counter_re_anchors_instead_of_manufacturing_a_long_interval() {
        let mut last = None;
        assert_eq!(presentation_interval_ms(&mut last, 10, 1_000_000), None);
        assert_eq!(
            presentation_interval_ms(&mut last, 14, 1_066_668),
            None,
            "four counters on is not one interval"
        );
        assert_eq!(last, Some((14, 1_066_668)), "but it is the new anchor");
    }

    /// A real stall *is* an interval, and a long one. The frame clock idles when nothing repaints,
    /// so the frame after a stall is still the next counter and its presentation time is the far
    /// side of the gap — which is exactly what the freeze rule needs to see.
    #[test]
    fn a_stall_between_two_consecutive_frames_is_reported_at_its_full_length() {
        let mut last = None;
        presentation_interval_ms(&mut last, 10, 1_000_000);
        let interval = presentation_interval_ms(&mut last, 11, 1_500_000).expect("an interval");
        assert!(
            (interval - 500.0).abs() < 0.001,
            "a half-second gap must arrive as 500 ms, not be clamped or split: {interval}"
        );
    }

    /// Time that does not move forward is not an interval. `presentation_time` is monotonic in
    /// practice; a backend that repeats or rewinds one must not produce a zero or negative sample
    /// for a standard deviation to be taken over.
    #[test]
    fn a_presentation_time_that_does_not_advance_yields_nothing() {
        let mut last = None;
        presentation_interval_ms(&mut last, 10, 1_000_000);
        assert_eq!(presentation_interval_ms(&mut last, 11, 1_000_000), None);
        let mut last = Some((10, 1_000_000));
        assert_eq!(presentation_interval_ms(&mut last, 11, 999_000), None);
    }

    /// The wiring, end to end: a published present health latches the scanout series off frame
    /// clock readings alone, and retiring it stops the readings landing anywhere.
    ///
    /// This is the assertion #173 is actually about — before it, `PresentSeries::Scanout` was
    /// unreachable on Linux and the controller only ever saw the submit fallback.
    #[test]
    fn frame_clock_readings_latch_the_scanout_series_and_stop_at_teardown() {
        let health = PresentHealth::default();
        assert_eq!(health.series(), PresentSeries::None);

        publish_present_health(&health);
        record_frame_presentation(1, 1_000_000);
        assert_eq!(
            health.series(),
            PresentSeries::None,
            "one frame is an anchor, not an interval"
        );
        record_frame_presentation(2, 1_016_667);
        assert_eq!(
            health.series(),
            PresentSeries::Scanout,
            "the Linux client now has a presentation cadence (#173)"
        );

        retire_present_health();
        // The clock keeps ticking after the session ends; nothing may reach the retired health.
        record_frame_presentation(3, 1_033_334);
        record_frame_presentation(4, 1_050_001);
        let sample = health.drain();
        assert_eq!(
            sample.present_sigma_ms, None,
            "two intervals is one sigma at most, and the post-teardown pair must not be in it"
        );
    }
}
