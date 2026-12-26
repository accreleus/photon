//! The host -> client video path: codec negotiation, the decode branch, and presentation health.
//!
//! Lifted out of [`super`] so the engine module holds signaling and the engine loop, and this
//! sibling holds video: [`VideoCodec`] negotiation, [`attach_video_branch`]'s depay/parse/decode
//! chain and its capture-time/decode-timing probes, and [`PresentHealth`], the windowed
//! present-interval tracker the playout controller adapts on.

use super::*;

/// Everything the platform's presentation tail needs from the neutral decode branch.
///
/// The branch above the tail measures the same four things on every platform — decode time, frames
/// leaving the decoder, the `abs-capture-time` stamp, and the running CPU-copy count — and hands
/// the counters over so the tail can close the books on each frame it takes delivery of.
pub(crate) struct VideoTailContext {
    pub(crate) latency: Arc<Mutex<LatencyInstrument>>,
    /// Cumulative full-frame CPU copies. A tail that maps a frame increments this; a tail that
    /// imports it as a GPU surface leaves it at zero, which is the whole point of the gate.
    pub(crate) cpu_maps: Arc<AtomicU64>,
    pub(crate) telemetry: Option<CandidateTelemetry>,
    /// Whether the present path can bind the decoder's own surface without copying it.
    pub(crate) native_surface_supported: bool,
    pub(crate) present_pacer: platform::PresentPacer,
    pub(crate) fatal_tx: mpsc::UnboundedSender<FatalReason>,
    /// Frames observed leaving the decoder's src pad, for Linux's health line. Drops are counted
    /// from `decoded_seq` on both platforms.
    #[cfg(all(target_os = "linux", feature = "gstreamer-linux"))]
    pub(crate) decoded_out: Arc<AtomicU64>,
    pub(crate) decoded_at: Arc<Mutex<DecodeStarts>>,
    /// PTS → the frame's decoder-exit sequence number, for [`UpstreamDrops`].
    pub(crate) decoded_seq: Arc<Mutex<DecodeStarts<u64>>>,
    pub(crate) capture_times: Arc<Mutex<CaptureTimes>>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum VideoCodec {
    H264,
    H265,
    /// MED-19. `vtdec_hw` advertises `video/x-av1, stream-format=obu-stream` and Quasar's
    /// encoder ships an AV1 chain (`node-agent/.../codec_chain.rs`), so the wire is real on both
    /// ends. VideoToolbox only *decodes* AV1 in hardware on M3-class silicon and later; on an
    /// earlier Apple Silicon Mac `vtdec_hw` fails to negotiate and the session reports a
    /// pipeline error rather than silently dropping to software, which is the same hardware-only
    /// contract H.264 and H.265 already have here.
    Av1,
}

impl VideoCodec {
    pub(super) fn elements(self) -> (&'static str, &'static str) {
        match self {
            Self::H264 => ("rtph264depay", "h264parse"),
            Self::H265 => ("rtph265depay", "h265parse"),
            Self::Av1 => ("rtpav1depay", "av1parse"),
        }
    }

    pub(super) fn label(self) -> &'static str {
        match self {
            Self::H264 => "H264",
            Self::H265 => "H265",
            Self::Av1 => "AV1",
        }
    }

    /// Caps the parser must produce for this platform's decoder to accept the stream.
    ///
    /// Delegated: the realignment AV1 needs is VideoToolbox's requirement, not a property of the
    /// codec. `nvav1dec` takes what `av1parse` produces.
    pub(super) fn parser_output_caps(self) -> Option<gst::Caps> {
        platform::parser_output_caps(self)
    }
}

pub(super) fn negotiated_video_codec(source: &gst::Pad) -> anyhow::Result<VideoCodec> {
    let caps = source
        .current_caps()
        .unwrap_or_else(|| source.query_caps(None));
    video_codec_from_caps(&caps)
}

/// Find the id the sender negotiated `abs-capture-time` under, from the offer SDP.
///
/// The id is a per-session negotiation, not a constant: the node agent happens to use 6 today, but
/// `rtpbin` renumbers extensions when it inserts TWCC, and any future sender may map it anywhere in
/// the one-byte range. Reading the wrong id yields whatever *other* extension occupies that slot,
/// silently reinterpreted as an NTP-64 capture time — a glass-to-glass number that looks plausible
/// and is fabricated. Returning `None` (no extension offered) is the honest outcome, and the caller
/// then emits no `GlassToGlassMs` at all.
///
/// Extensions declared before the first `m=` line are session-level and apply to every media
/// section; extensions inside the video section apply to it. Both are accepted; one scoped to
/// another media type is not.
pub(super) fn abs_capture_time_ext_id(sdp: &str) -> Option<u32> {
    // `None` = session level (applies to video too), `Some(true)` = inside the video section.
    let mut in_video_scope: Option<bool> = None;
    for line in sdp.lines() {
        let line = line.trim_end_matches('\r');
        if let Some(media) = line.strip_prefix("m=") {
            in_video_scope = Some(media.starts_with("video"));
            continue;
        }
        if in_video_scope == Some(false) {
            continue;
        }
        let Some(rest) = line.strip_prefix("a=extmap:") else {
            continue;
        };
        // `a=extmap:<id>[/<direction>] <uri> [<extensionattributes>]`
        let mut fields = rest.split_whitespace();
        let (Some(id_field), Some(uri)) = (fields.next(), fields.next()) else {
            continue;
        };
        if uri != ABS_CAPTURE_TIME_URI {
            continue;
        }
        let id: u32 = id_field.split('/').next()?.parse().ok()?;
        // One-byte headers carry ids 1..=14; 0 is reserved and 15 terminates the block. An id
        // outside that range cannot be read by `extension_onebyte_header`, so treat it as absent
        // rather than handing GStreamer a truncating cast.
        if (1..=14).contains(&id) {
            return Some(id);
        }
        return None;
    }
    None
}

/// The codec negotiated on `source`, when this client offered to decode it for the session.
///
/// Asked before anything is built for the pad: a pad carrying any other codec gets no
/// depayloader, parser or decoder, and the error is the refusal itself
/// ([`crate::advertised_codecs::OfferRefused`]).
pub(super) fn offered_video_codec(
    source: &gst::Pad,
    advertised: crate::advertised_codecs::AdvertisedCodecs,
) -> anyhow::Result<VideoCodec> {
    let codec = negotiated_video_codec(source)?;
    if !advertised.allows(codec.label()) {
        return Err(crate::advertised_codecs::OfferRefused::codec("video", codec.label()).into());
    }
    Ok(codec)
}

/// Build the decode branch for the video pad webrtcbin exposed, for the codec negotiated on it
/// and only when this client offered that codec ([`offered_video_codec`]).
pub(super) fn attach_negotiated_video_branch(
    pipeline: &gst::Pipeline,
    source: &gst::Pad,
    advertised: crate::advertised_codecs::AdvertisedCodecs,
    present_pacer: PresentPacer,
    instrumentation: VideoBranchInstrumentation,
    fatal_tx: mpsc::UnboundedSender<FatalReason>,
) -> anyhow::Result<(VideoCodec, VideoFlow)> {
    let codec = offered_video_codec(source, advertised)?;
    let flow = attach_video_branch(
        pipeline,
        source,
        codec,
        present_pacer,
        instrumentation,
        fatal_tx,
    )?;
    Ok((codec, flow))
}

pub(super) fn video_codec_from_caps(caps: &gst::CapsRef) -> anyhow::Result<VideoCodec> {
    let structure = caps
        .structure(0)
        .ok_or_else(|| anyhow::anyhow!("incoming video RTP pad has no negotiated caps"))?;
    let encoding = structure
        .get::<String>("encoding-name")
        .map_err(|_| anyhow::anyhow!("incoming video RTP caps have no encoding-name: {caps}"))?;
    match encoding.to_ascii_uppercase().as_str() {
        "H264" => Ok(VideoCodec::H264),
        "H265" | "HEVC" => Ok(VideoCodec::H265),
        "AV1" => Ok(VideoCodec::Av1),
        other => Err(anyhow::anyhow!(
            "unsupported negotiated video codec '{other}'"
        )),
    }
}

pub(super) struct VideoBranchInstrumentation {
    pub(super) latency: Arc<Mutex<LatencyInstrument>>,
    /// Cumulative full-frame CPU copies performed on the decode side. Stays at zero on the native
    /// path, which is the whole point of the zero-copy gate.
    pub(super) cpu_maps: Arc<AtomicU64>,
    pub(super) telemetry: Option<CandidateTelemetry>,
    /// Whether the present sink can bind a VideoToolbox `CVPixelBuffer` directly. When it cannot
    /// (the operator forced the CPU reference convert), the branch produces [`FramePixels`] and
    /// says so, rather than handing over a surface the sink would have to map.
    pub(super) native_surface_supported: bool,
    /// The id `abs-capture-time` was negotiated under, from the offer's `a=extmap:` line.
    /// [`ABS_CAPTURE_TIME_EXT_ABSENT`] means the sender never offered it, and no glass-to-glass
    /// number is produced.
    pub(super) abs_capture_time_ext_id: Arc<AtomicU32>,
}

#[cfg(not(all(target_os = "android", feature = "gstreamer-android")))]
pub(super) fn attach_video_branch(
    pipeline: &gst::Pipeline,
    source: &gst::Pad,
    codec: VideoCodec,
    present_pacer: PresentPacer,
    instrumentation: VideoBranchInstrumentation,
    fatal_tx: mpsc::UnboundedSender<FatalReason>,
) -> anyhow::Result<VideoFlow> {
    let VideoBranchInstrumentation {
        latency,
        cpu_maps,
        telemetry,
        native_surface_supported,
        abs_capture_time_ext_id,
    } = instrumentation;
    let queue = gst::ElementFactory::make("queue")
        .name("decoded-video-queue")
        .property("max-size-buffers", VIDEO_QUEUE_DEPTH)
        .property("max-size-bytes", 0u32)
        .property("max-size-time", 0u64)
        .property_from_str("leaky", "downstream")
        .build()?;
    let (depay_name, parser_name) = codec.elements();
    let depay = gst::ElementFactory::make(depay_name)
        .name("video-depayloader")
        .build()?;
    let mut parser = gst::ElementFactory::make(parser_name).name("video-parser");
    if matches!(codec, VideoCodec::H264 | VideoCodec::H265) {
        // Re-insert the parameter sets ahead of every keyframe so a mid-stream join or a
        // post-restart keyframe decodes without waiting for the next SPS/PPS.
        parser = parser.property("config-interval", -1i32);
    }
    let parser = parser.build()?;
    keep_back_until_the_format_is_known(&parser);
    let realign = codec
        .parser_output_caps()
        .map(|caps| {
            gst::ElementFactory::make("capsfilter")
                .name("video-parser-caps")
                .property("caps", caps)
                .build()
        })
        .transpose()?;
    // Ask before building. A machine that cannot decode this codec at all is a different kind of
    // failure from a pipeline that would not start — policy tiers the two differently — and the
    // distinction is lost if the decoder's absence arrives as a generic branch-build error.
    if let Some(reason) = platform::decode_unsupported(codec) {
        let _ = fatal_tx.send(FatalReason::DecodeUnsupported {
            codec: codec.label().to_ascii_lowercase(),
            reason: reason.clone(),
        });
        return Err(anyhow::anyhow!(reason));
    }
    let decoder = platform::make_video_decoder(codec)?;
    let decoder_name = platform::video_decoder_name(codec);

    trace_pad_buffers(source, "incoming RTP packets", 6_000);
    let parser_src = realign
        .as_ref()
        .unwrap_or(&parser)
        .static_pad("src")
        .expect("video parser has src pad");
    trace_pad_buffers(&parser_src, "parsed access units", 600);
    if matches!(codec, VideoCodec::H265) {
        super::stream_capture::attach_h265(&parser_src);
    }
    // Only AV1, and only where the platform says its decoder needs protecting: on Apple a stock
    // `vtdec_hw` dereferences null when AV1 caps carry no `codec_data`, while the patched plugin
    // builds the `av1C` record from the sequence header OBU itself. Which of those is installed is
    // the adapter's question to answer, not this branch's.
    if matches!(codec, VideoCodec::Av1) {
        platform::guard_decoder_input(codec, &parser_src, &fatal_tx)?;
    }
    let decoder_src = decoder
        .static_pad("src")
        .expect("video decoder has src pad");
    trace_pad_buffers(&decoder_src, "decoder output frames", 600);
    let flow = VideoFlow {
        rtp_packets: count_pad_buffers(source),
        access_units: count_pad_buffers(&parser_src),
        decoded: count_pad_buffers(&decoder_src),
        keyframe_pad: depay.static_pad("sink").expect("depayloader has sink pad"),
        parked: None,
    };

    // Glass-to-glass: read the sender's always-on `abs-capture-time` RTP header extension before
    // the depayloader, keyed by the PTS the jitter buffer has already stamped on the packet — the
    // same PTS the depayloader propagates onto the access unit and the decoder onto the frame.
    let capture_times = Arc::new(Mutex::new(CaptureTimes::default()));
    let probe_capture_times = capture_times.clone();
    let capture_ext_seen = Arc::new(AtomicBool::new(false));
    let probe_capture_seen = capture_ext_seen.clone();
    let capture_telemetry = telemetry.clone();
    let probe_ext_id = abs_capture_time_ext_id.clone();
    source.add_probe(gst::PadProbeType::BUFFER, move |_pad, info| {
        // The id is per-session and comes from the offer. Absent means the sender never offered the
        // extension, so there is nothing to read and no glass-to-glass number to produce; reading
        // some other extension that happens to sit at a guessed id would fabricate one.
        let ext_id = probe_ext_id.load(Ordering::Relaxed);
        if ext_id == ABS_CAPTURE_TIME_EXT_ABSENT {
            return gst::PadProbeReturn::Ok;
        }
        if let Some(buffer) = info.buffer() {
            if let (Some(pts), Some(ntp64)) = (buffer.pts(), read_abs_capture_time(buffer, ext_id))
            {
                if let Ok(mut times) = probe_capture_times.lock() {
                    times.record(pts.nseconds(), ntp64);
                }
                if !probe_capture_seen.swap(true, Ordering::SeqCst) {
                    crate::log_line!(
                        "photon-gstreamer: abs-capture-time present (extmap-{ext_id}); \
                         glass-to-glass is measurable"
                    );
                    if let Some(telemetry) = &capture_telemetry {
                        telemetry.event(CandidateEvent::Diagnostic {
                            message: format!(
                                "abs-capture-time RTP header extension observed (extmap-{ext_id}); \
                                 GlassToGlassMs is derived from it, subject to sender/receiver \
                                 clock offset"
                            ),
                        });
                    }
                }
            }
        }
        gst::PadProbeReturn::Ok
    });

    // Decode timing, decoder-only (MED-15): started on the parser's src pad, ended on the
    // decoder's src pad. Ending it at the appsink instead would fold in the decoded-frame queue's
    // residency and would be survivor-biased, because a frame the leaky queue drops never reaches
    // the appsink at all.
    let decode_starts = Arc::new(Mutex::new(DecodeStarts::default()));
    let probe_decode_starts = decode_starts.clone();
    parser_src.add_probe(gst::PadProbeType::BUFFER, move |_pad, info| {
        if let Some(pts) = info.buffer().and_then(|buffer| buffer.pts()) {
            if let Ok(mut starts) = probe_decode_starts.lock() {
                starts.record(pts.nseconds(), Instant::now());
            }
        }
        gst::PadProbeReturn::Ok
    });

    // Everything between the decoder and the appsink is latest-wins: the queue leaks downstream at
    // depth 2 and the appsink drops at depth 1. Neither stage counts what it discards, so each
    // frame leaving the decoder is numbered and the tail counts the gaps in the numbers it
    // receives (`UpstreamDrops`, #330); the pacer's eviction is the third stage and is counted at
    // the push (MED-16).
    let decoded_out = Arc::new(AtomicU64::new(0));
    let decoded_at = Arc::new(Mutex::new(DecodeStarts::default()));
    let decoded_seq = Arc::new(Mutex::new(DecodeStarts::<u64>::default()));
    let probe_decoded_out = decoded_out.clone();
    let probe_decoded_at = decoded_at.clone();
    let probe_decoded_seq = decoded_seq.clone();
    let probe_decode_starts = decode_starts.clone();
    let decode_telemetry = telemetry.clone();
    let decoded_format = parser.static_pad("src").expect("parser src");
    decoder_src.add_probe(gst::PadProbeType::BUFFER, move |_pad, info| {
        if let Some(pts) = info.buffer().and_then(|buffer| buffer.pts()) {
            let now = Instant::now();
            let sequence = probe_decoded_out.fetch_add(1, Ordering::Relaxed);
            // Every frame the decoder hands on, whatever its timing record says: the rate.
            if let Some(telemetry) = decode_telemetry.as_ref() {
                telemetry.metric(
                    MetricName::FramesDecoded,
                    crate::media_candidate::MeasurementSource::CandidateInternal,
                    1.0,
                );
            }
            if let Ok(mut sequences) = probe_decoded_seq.lock() {
                sequences.record(pts.nseconds(), sequence);
            }
            if sequence == 0 {
                if let Some(telemetry) = decode_telemetry.as_ref() {
                    telemetry.event(CandidateEvent::DecodedCodec {
                        mime_type: format!("video/{}", codec.label()),
                        h264_profile: matches!(codec, VideoCodec::H264)
                            .then(|| {
                                let caps = decoded_format.current_caps()?;
                                caps.structure(0)?.get::<String>("profile").ok()
                            })
                            .flatten(),
                    });
                }
            }
            if let Ok(mut exits) = probe_decoded_at.lock() {
                exits.record(pts.nseconds(), now);
            }
            let started = probe_decode_starts
                .lock()
                .ok()
                .and_then(|mut starts| starts.take(pts.nseconds()));
            if let (Some(started), Some(telemetry)) = (started, decode_telemetry.as_ref()) {
                telemetry.metric(
                    MetricName::DecodeMs,
                    crate::media_candidate::MeasurementSource::CandidateInternal,
                    now.duration_since(started).as_secs_f64() * 1000.0,
                );
            }
        }
        gst::PadProbeReturn::Ok
    });

    // The presentation tail is the one part of the decode branch that is genuinely per-platform:
    // Apple pulls samples out of an `appsink` and presents them through the shared Metal adapter,
    // Linux hands the decoded buffers straight to `gtk4paintablesink`. Everything above this line
    // — depay, parse, decode, and all four measurement probes — is the same on both.
    let tail = platform::attach_video_tail(VideoTailContext {
        latency,
        cpu_maps,
        telemetry,
        native_surface_supported,
        present_pacer,
        fatal_tx,
        #[cfg(all(target_os = "linux", feature = "gstreamer-linux"))]
        decoded_out,
        decoded_at,
        decoded_seq,
        capture_times,
    })?;

    // Never put a leaky queue in front of the depayloader: each buffer there is one RTP packet,
    // not one video frame, so dropping under startup pressure corrupts arbitrary H.26x fragments
    // and leaves the decoder waiting for the next IDR. Bound the decoded-frame side instead.
    let mut branch = vec![&depay, &parser];
    if let Some(realign) = &realign {
        branch.push(realign);
    }
    branch.extend([&decoder, &queue]);
    branch.extend(tail.iter());
    pipeline.add_many(branch.iter().copied())?;
    gst::Element::link_many(branch.iter().copied())?;
    for element in &branch {
        element.sync_state_with_parent()?;
    }
    source.link(&depay.static_pad("sink").expect("depayloader has sink pad"))?;
    crate::log_line!(
        "photon-gstreamer: video branch attached: {} -> {} -> {} -> {} -> {}",
        codec.label(),
        parser_name,
        decoder_name,
        if native_surface_supported {
            "zero-copy surface"
        } else {
            "CPU planes (software fallback)"
        },
        platform::present_tail_label(),
    );
    Ok(flow)
}

/// Android's branch ends at parsed access units: its decoder is NDK `AMediaCodec`, outside the
/// pipeline (ADR-0008 §2), so there is no decoder element and no decoder pad to probe. The adapter
/// keeps the same books from its codec thread. As on every platform it is called by
/// [`attach_negotiated_video_branch`] only, after the check of the offered codecs.
#[cfg(all(target_os = "android", feature = "gstreamer-android"))]
pub(super) use super::android::attach_video_branch;

/// The video branch's own buffer counts at three points, and the pad a keyframe request leaves
/// from (#42). The engine's ticker reads them. They are this branch's counts, not `get-stats`':
/// after an SSRC change `get-stats` can carry a stale `inbound-rtp` section that stops growing
/// while packets still arrive, and it says nothing about what the decoder made of them.
#[derive(Clone)]
pub(super) struct VideoFlow {
    rtp_packets: Arc<AtomicU64>,
    access_units: Arc<AtomicU64>,
    decoded: Arc<AtomicU64>,
    /// The depayloader's sink pad. An upstream `GstForceKeyUnit` pushed from here reaches
    /// webrtcbin's RTP session, which sends the sender an RTCP PLI (or FIR), whichever the
    /// offer's `a=rtcp-fb` negotiated. That is how a WebRTC receiver asks for a keyframe; no
    /// signaling message is involved.
    keyframe_pad: gst::Pad,
    /// Set while the decoder has nothing to draw on ([`FlowReading::parked`]). `None` where the
    /// decoder is an element of the pipeline and never waits for a surface.
    parked: Option<Arc<AtomicBool>>,
}

/// One reading of [`VideoFlow`]'s counts.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct FlowReading {
    /// RTP packets that reached the branch from webrtcbin.
    pub(super) rtp_packets: u64,
    /// Access units the parser handed the decoder.
    pub(super) access_units: u64,
    /// Frames the decoder produced.
    pub(super) decoded: u64,
    /// The decoder is idle on purpose, because the shell's surface is gone (Android). Packets that
    /// become no frames are then no stall: the adapter asks for a keyframe itself when a surface is
    /// back, and ends the session when none comes (`media_android::decode_loop::PARKED_LIMIT`).
    pub(super) parked: bool,
}

#[cfg(all(target_os = "android", feature = "gstreamer-android"))]
impl VideoFlow {
    /// A flow whose decoder is outside the pipeline: `decoded` is the adapter's own count of the
    /// frames that its codec gave out, and `parked` its word that it has no surface.
    pub(super) fn with_external_decoder(
        source: &gst::Pad,
        access_units: &gst::Pad,
        keyframe_pad: gst::Pad,
        decoded: Arc<AtomicU64>,
        parked: Arc<AtomicBool>,
    ) -> Self {
        VideoFlow {
            rtp_packets: count_pad_buffers(source),
            access_units: count_pad_buffers(access_units),
            decoded,
            keyframe_pad,
            parked: Some(parked),
        }
    }
}

impl VideoFlow {
    pub(super) fn reading(&self) -> FlowReading {
        FlowReading {
            rtp_packets: self.rtp_packets.load(Ordering::Relaxed),
            access_units: self.access_units.load(Ordering::Relaxed),
            decoded: self.decoded.load(Ordering::Relaxed),
            parked: self
                .parked
                .as_ref()
                .is_some_and(|parked| parked.load(Ordering::Relaxed)),
        }
    }

    /// Ask the sender for a keyframe with every parameter set ahead of it. Returns whether the
    /// event was handled upstream (webrtcbin turns it into RTCP; the sender's answer is a
    /// keyframe, or nothing if it ignores PLI).
    pub(super) fn request_keyframe(&self) -> bool {
        let event = gst_video::UpstreamForceKeyUnitEvent::builder()
            .all_headers(true)
            .build();
        self.keyframe_pad.push_event(event)
    }
}

/// Keep from `parser` what it cannot read, until the stream itself has told it the format (#474).
///
/// The depayloader names the format in its caps, and mostly sends nothing before them.
/// `rtph265depay` does not ask for the VPS: with that one lost, and the host's offer not carrying all
/// three parameter sets, it hands on pictures without caps. Two things came of that, and both end
/// here:
///
/// - **A gap,** which is how a lost packet is passed on. A parser with no caps for its source pad
///   makes some up for it, out of what the decoder accepts and with no parameter set. Apple's
///   decoders refuse to open on those with an error, and an error ends the session.
/// - **The pictures.** The parser kept them, and spoiled the next keyframe with them.
///
/// For a picture that is dropped here a keyframe is asked for, with its parameter sets, as the
/// depayloader does for the sets it does miss: the engine's own watch ([`VideoWatch`]) begins with the
/// first frame. If none comes, the player's deadline for the first picture ends the launch.
fn keep_back_until_the_format_is_known(parser: &gst::Element) {
    let (Some(sink), Some(src)) = (parser.static_pad("sink"), parser.static_pad("src")) else {
        return;
    };
    let arrivals = gst::PadProbeType::EVENT_DOWNSTREAM
        | gst::PadProbeType::BUFFER
        | gst::PadProbeType::BUFFER_LIST;
    let asked = Mutex::new(None::<Instant>);
    sink.add_probe(arrivals, move |sink, info| match &info.data {
        Some(gst::PadProbeData::Event(event))
            if event.type_() == gst::EventType::Gap && !src.has_current_caps() =>
        {
            gst::PadProbeReturn::Drop
        }
        Some(gst::PadProbeData::Buffer(_) | gst::PadProbeData::BufferList(_))
            if !sink.has_current_caps() =>
        {
            let mut asked = asked
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if asked.is_none() {
                crate::log_line!(
                    "photon-gstreamer: pictures without a format are dropped; asking for a keyframe"
                );
            }
            let now = Instant::now();
            if asked.is_none_or(|at| now.duration_since(at) >= FORMAT_ASKED_EVERY) {
                *asked = Some(now);
                drop(asked);
                sink.push_event(
                    gst_video::UpstreamForceKeyUnitEvent::builder()
                        .all_headers(true)
                        .build(),
                );
            }
            gst::PadProbeReturn::Drop
        }
        _ => gst::PadProbeReturn::Ok,
    });
}

/// How often a keyframe is asked for while pictures come without a format.
pub(super) const FORMAT_ASKED_EVERY: Duration = Duration::from_millis(500);

/// Count every buffer that crosses `pad`.
fn count_pad_buffers(pad: &gst::Pad) -> Arc<AtomicU64> {
    let count = Arc::new(AtomicU64::new(0));
    let probe_count = count.clone();
    pad.add_probe(gst::PadProbeType::BUFFER, move |_pad, _info| {
        probe_count.fetch_add(1, Ordering::Relaxed);
        gst::PadProbeReturn::Ok
    });
    count
}

pub(super) fn trace_pad_buffers(pad: &gst::Pad, stage: &'static str, interval: u64) {
    let count = Arc::new(AtomicU64::new(0));
    pad.add_probe(gst::PadProbeType::BUFFER, move |_pad, _info| {
        let value = count.fetch_add(1, Ordering::Relaxed) + 1;
        if value == 1 || value.is_multiple_of(interval) {
            crate::log_line!("photon-gstreamer: {stage}={value}");
        }
        gst::PadProbeReturn::Ok
    });
}

/// Read the 8-byte NTP-64 `abs-capture-time` one-byte RTP header extension, if present.
///
/// `ext_id` is the id the offer negotiated, never a compile-time constant — see
/// [`abs_capture_time_ext_id`].
pub(super) fn read_abs_capture_time(buffer: &gst::BufferRef, ext_id: u32) -> Option<u64> {
    let ext_id = u8::try_from(ext_id).ok()?;
    let rtp = gst_rtp::RTPBuffer::from_buffer_readable(buffer).ok()?;
    let data = rtp.extension_onebyte_header(ext_id, 0)?;
    let bytes: [u8; 8] = data.get(..8)?.try_into().ok()?;
    Some(u64::from_be_bytes(bytes))
}

/// Bounded PTS → sender capture wall clock map, filled by the RTP probe and drained at the
/// appsink. Same shape as [`DecodeStarts`], but the value is an NTP-64 rather than an `Instant`.
#[derive(Default)]
pub(crate) struct CaptureTimes {
    pub(super) by_pts: HashMap<u64, u64>,
    pub(super) order: VecDeque<u64>,
}

impl CaptureTimes {
    pub(super) fn record(&mut self, pts_ns: u64, capture_ntp64: u64) {
        if self.by_pts.insert(pts_ns, capture_ntp64).is_none() {
            self.order.push_back(pts_ns);
        }
        while self.order.len() > CAPTURE_TIME_CAPACITY {
            if let Some(expired) = self.order.pop_front() {
                self.by_pts.remove(&expired);
            }
        }
    }

    pub(super) fn take(&mut self, pts_ns: u64) -> Option<u64> {
        self.by_pts.remove(&pts_ns)
    }
}

/// Bounded PTS → value map: decode start or exit `Instant`s, or (`DecodeStarts<u64>`) the
/// decoder-exit sequence number [`UpstreamDrops`] reads at the tail.
pub(crate) struct DecodeStarts<T = Instant> {
    pub(super) by_pts: HashMap<u64, T>,
    pub(super) order: VecDeque<u64>,
}

impl<T> Default for DecodeStarts<T> {
    fn default() -> Self {
        DecodeStarts {
            by_pts: HashMap::new(),
            order: VecDeque::new(),
        }
    }
}

impl<T> DecodeStarts<T> {
    pub(super) fn record(&mut self, pts_ns: u64, started: T) {
        if self.by_pts.insert(pts_ns, started).is_none() {
            self.order.push_back(pts_ns);
        }
        while self.order.len() > DECODE_TIMER_CAPACITY {
            if let Some(expired) = self.order.pop_front() {
                self.by_pts.remove(&expired);
            }
        }
    }

    pub(super) fn take(&mut self, pts_ns: u64) -> Option<T> {
        self.by_pts.remove(&pts_ns)
    }
}

/// Frames the latest-wins stages between the decoder and the tail (the decoded-frame queue's
/// `leaky=downstream`, the appsink's `drop=true`) discarded, counted by **sequence** (#330).
///
/// Each frame leaving the decoder gets the next sequence number; at the tail, a frame whose
/// number skips past the last one that arrived proves exactly that many were dropped on the way.
/// The difference of two running counters (decoded minus arrived) does not: it is also every frame
/// still in flight between them, and it rises and falls by one with each frame, so reporting
/// each rise counted nearly every frame as a drop (about 57 a second at 60 fps).
#[derive(Debug, Default)]
pub(crate) struct UpstreamDrops {
    last_arrived: Option<u64>,
}

impl UpstreamDrops {
    /// A frame with decoder-exit number `sequence` reached the tail: how many frames before it
    /// were dropped since the last arrival. `None` (its number was not found) counts nothing.
    pub(crate) fn on_arrival(&mut self, sequence: Option<u64>) -> u64 {
        let Some(sequence) = sequence else {
            return 0;
        };
        let dropped = match self.last_arrived {
            Some(last) if sequence > last => sequence - last - 1,
            Some(_) => return 0,
            None => 0,
        };
        self.last_arrived = Some(sequence);
        dropped
    }
}

/// Windowed presentation health: present-interval σ and a freeze count (MED-01).
///
/// σ reaches the playout controller only from the scanout series — see [`PresentHealth::drain`],
/// which is where that distinction is enforced and explained. Freezes reach it from either.
///
/// The browser receiver adapts on present-interval σ plus `getStats` freeze counts, because
/// those are the two things that correlate with what a player actually perceives — loss and
/// freeze counters do not (#108). webrtcbin reports no freeze accounting, so freezes are
/// detected here with the W3C `freezeCount` rule: an interval longer than
/// `max(3 × mean, mean + 150 ms)`.
///
/// The mean is taken over a **recent window**, not the session (review item 11). Quasar's ABR
/// governor changes the source frame rate mid-session, and a lifetime mean straddling a 60 -> 30
/// fps step sits between the two cadences: every interval at the new rate then looks like a
/// deviation, and the freeze threshold is computed against a frame rate the stream no longer
/// has. A window of `FREEZE_MEAN_WINDOW` intervals tracks the current cadence within a few
/// seconds of a step, so the rule keeps meaning "much longer than frames are arriving now".
///
/// ## Which cadence, and what happens when there is no screen
///
/// The signal is *scanout* cadence — `CAMetalDrawable.presentedTime` — because `upload()` returns
/// after an asynchronous commit and submit cadence stays smooth precisely when presentation is in
/// trouble. A headless run has no drawable and no presented callbacks at all, so that series is
/// empty and the controller would see "no evidence" every window and hold its opening target for
/// the whole session: the adaptation the run exists to observe would never happen, and a flat
/// trajectory would look like a decision rather than an absence.
///
/// So submit intervals are accepted as a **fallback**, and only until the first scanout is seen.
/// The first `record_scanout_interval` latches the real series permanently, which is also the
/// right behaviour if a display later stops presenting: an empty window then genuinely means the
/// screen stopped, and holding is the correct answer. [`PresentHealth::series`] reports which one
/// is live so evidence never has to guess.
///
/// ## What the fallback may and may not be used for
///
/// The fallback is a cadence, not a *presentation* cadence, and the difference decides what may
/// be computed from it.
///
/// σ may not. Decode arrivals on a healthy 60 fps link have a σ around 30 ms — nothing is pacing
/// them — which is well past the playout controller's 18 ms degraded threshold. Handed that, the
/// controller inflates the receive buffer 1.5× per window until it pins at the 150 ms cap, on a
/// link with no loss and no freezes, and the trajectory looks like a decision about the network
/// when it is an artefact of having no screen (accreleus/photon#161). [`PresentHealth::drain`]
/// therefore withholds σ while the fallback is live.
///
/// Freezes may. A gap much longer than frames are currently arriving means frames stopped
/// reaching the sink, which is true on either series, and it is the signal that re-inflates the
/// buffer when something is actually wrong. Withholding freezes too would leave a client with no
/// scanout series unable to react to anything at all.
///
/// The honest consequence is that a run on the fallback holds the tier's `playout0` unless
/// something freezes. For a headless harness run that is correct: it presents nothing, and there
/// is nothing better to be had.
///
/// The Linux client used to be in that position for a different reason — its sink publishes a
/// paintable rather than a presented-frame callback — and is not any more. #173 reads
/// `GdkFrameTimings::presentation_time` off the frame clock of the widget the shell draws into
/// and feeds it through `record_scanout_interval`, so a mapped window on a compositor that
/// reports presentation times latches a real scanout series and adapts on σ exactly as macOS
/// does. The fallback stays for the cases where that is genuinely absent: an unmapped window, a
/// compositor that reports nothing, and every session before its first presented frame.
#[derive(Clone, Default)]
pub(crate) struct PresentHealth {
    pub(super) inner: Arc<Mutex<PresentHealthInner>>,
}

/// Which cadence is currently driving the playout controller.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum PresentSeries {
    /// No interval of either kind has been recorded yet.
    None,
    /// `CAMetalDrawable.presentedTime` — what the panel actually showed.
    Scanout,
    /// Present-worker submit cadence: when the frame was handed on, not when it was shown.
    ///
    /// Live wherever no scanout timing exists: a headless harness run, a Linux window that is
    /// unmapped or whose compositor reports no presentation time, and every session before its
    /// first presented frame. Carries freezes but not σ; see [`PresentHealth::drain`] for why the
    /// two are treated differently.
    SubmitFallback,
}

impl PresentSeries {
    pub(super) fn label(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Scanout => "scanout",
            Self::SubmitFallback => "submit-fallback",
        }
    }
}

pub(super) struct PresentHealthInner {
    /// Intervals since the last controller evaluation, for σ.
    pub(super) window: Vec<f64>,
    /// Trailing intervals the freeze rule takes its mean over, newest last.
    pub(super) recent: VecDeque<f64>,
    pub(super) recent_sum: f64,
    pub(super) freezes: u32,
    /// Freezes observed over the whole session, for the HUD's cumulative field.
    pub(super) freezes_total: u32,
    pub(super) frozen_ms_total: f64,
    /// Which series the recorded intervals came from.
    pub(super) series: PresentSeries,
}

impl Default for PresentHealthInner {
    fn default() -> Self {
        Self {
            window: Vec::new(),
            recent: VecDeque::new(),
            recent_sum: 0.0,
            freezes: 0,
            freezes_total: 0,
            frozen_ms_total: 0.0,
            series: PresentSeries::None,
        }
    }
}

pub(super) const FREEZE_ABSOLUTE_MARGIN_MS: f64 = 150.0;
/// Intervals the freeze rule's mean is taken over — about two seconds at 60 fps, so an ABR frame
/// rate change is tracked within a couple of controller windows instead of never.
pub(super) const FREEZE_MEAN_WINDOW: usize = 120;
/// Intervals needed before the mean is trusted enough to call anything a freeze. Below this the
/// stream is still starting and every interval is unrepresentative.
pub(super) const FREEZE_MEAN_MIN_SAMPLES: usize = 8;

impl PresentHealth {
    /// Record one on-screen interval.
    ///
    /// This is the authoritative series. The first call latches it: any submit-interval fallback
    /// already in progress is discarded, because mixing two cadences into one sigma would make
    /// the controller adapt on an artefact of the switch.
    ///
    /// Fed by `CAMetalDrawable.presentedTime` on Apple and, since #173, by
    /// `GdkFrameTimings::presentation_time` on Linux — the compositor's own answer to the same
    /// question, read off the widget's frame clock by the shell because `gtk4paintablesink`
    /// publishes a paintable rather than a presented-frame callback. Both are "when the panel
    /// showed it"; neither is "when we handed it on".
    pub(super) fn record_scanout_interval(&self, interval_ms: f64) {
        let Ok(mut inner) = self.inner.lock() else {
            return;
        };
        if inner.series != PresentSeries::Scanout {
            inner.series = PresentSeries::Scanout;
            inner.window.clear();
            inner.recent.clear();
            inner.recent_sum = 0.0;
        }
        Self::record(&mut inner, interval_ms);
    }

    /// Record one present-worker submit interval, used only while nothing has ever been scanned
    /// out — see the type docs. A no-op once a real display has reported.
    pub(super) fn record_submit_interval(&self, interval_ms: f64) {
        let Ok(mut inner) = self.inner.lock() else {
            return;
        };
        if inner.series == PresentSeries::Scanout {
            return;
        }
        inner.series = PresentSeries::SubmitFallback;
        Self::record(&mut inner, interval_ms);
    }

    /// Which cadence is currently feeding the controller.
    pub(super) fn series(&self) -> PresentSeries {
        self.inner
            .lock()
            .map(|inner| inner.series)
            .unwrap_or(PresentSeries::None)
    }

    pub(super) fn record(inner: &mut PresentHealthInner, interval_ms: f64) {
        if inner.recent.len() >= FREEZE_MEAN_MIN_SAMPLES {
            let mean = inner.recent_sum / inner.recent.len() as f64;
            if interval_ms > (3.0 * mean).max(mean + FREEZE_ABSOLUTE_MARGIN_MS) {
                inner.freezes = inner.freezes.saturating_add(1);
                inner.freezes_total = inner.freezes_total.saturating_add(1);
                inner.frozen_ms_total += interval_ms - mean;
                // A freeze is not the cadence. Letting it into the mean would raise the bar for
                // the next one, so a run of stalls would progressively stop counting.
                inner.window.push(interval_ms);
                return;
            }
        }
        if inner.recent.len() == FREEZE_MEAN_WINDOW {
            if let Some(evicted) = inner.recent.pop_front() {
                inner.recent_sum -= evicted;
            }
        }
        inner.recent_sum += interval_ms;
        inner.recent.push_back(interval_ms);
        inner.window.push(interval_ms);
    }

    /// Consume the window into one controller sample.
    ///
    /// σ is withheld unless the window came from a real scanout cadence. The submit fallback is
    /// not a presentation cadence: with no display, nothing paces presentation, so its
    /// "intervals" are decode arrivals, whose σ on a healthy 60 fps link sits around 30 ms — well
    /// past the controller's 18 ms degraded threshold. Fed that, the controller does exactly what
    /// it is designed to do and inflates 1.5× per window until it pins at the 150 ms cap, on a
    /// link with zero loss and zero freezes (accreleus/photon#161).
    ///
    /// **Freezes are not withheld.** A submit stall is a real stall — frames stopped reaching the
    /// sink — and it is what re-inflates the buffer when something is genuinely wrong.
    /// Suppressing it would leave a client with no scanout series — a headless run, an unmapped
    /// window, a compositor that reports no presentation time — with a controller that could
    /// never react to anything. σ is the part that means something different between the two
    /// series; a freeze means the same thing in both.
    ///
    /// The decision is made here, under the same lock that clears the window, so a first scanout
    /// arriving between the drain and a separate `series()` read cannot have a fallback window
    /// labelled as a scanout one.
    pub(super) fn drain(&self) -> PlayoutHealthSample {
        let Ok(mut inner) = self.inner.lock() else {
            return PlayoutHealthSample {
                present_sigma_ms: None,
                freezes: 0,
            };
        };
        let sigma = (inner.series == PresentSeries::Scanout)
            .then(|| standard_deviation(&inner.window))
            .flatten();
        inner.window.clear();
        let freezes = std::mem::take(&mut inner.freezes);
        PlayoutHealthSample {
            present_sigma_ms: sigma,
            freezes,
        }
    }

    /// Cumulative freeze accounting for the latency report.
    pub(super) fn totals(&self) -> (Option<u32>, Option<f64>) {
        match self.inner.lock() {
            Ok(inner) => (Some(inner.freezes_total), Some(inner.frozen_ms_total)),
            Err(_) => (None, None),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media_gstreamer::tests::skip_without_hardware_decode;

    // The one platform item the neutral tests still use: the decode branch's negotiated caps. Not on
    // Android, whose decoder is no element of the pipeline: there are no caps behind it.
    #[cfg(not(target_os = "android"))]
    use super::platform::decoded_video_caps;

    #[test]
    fn upstream_drops_count_only_gaps_not_frames_in_flight() {
        // #330: a steady stream with one or two frames always in flight between the decoder and
        // the tail arrives in order, so nothing was dropped and the counter must stay at 0. The
        // running-difference count this replaces reported nearly one drop per frame here.
        let mut drops = UpstreamDrops::default();
        let total: u64 = (0..3_600)
            .map(|sequence| drops.on_arrival(Some(sequence)))
            .sum();
        assert_eq!(total, 0);

        // A frame the leaky queue discarded shows up as a gap in the numbers.
        assert_eq!(drops.on_arrival(Some(3_602)), 2);
        // An unknown number (its PTS was not recorded) and a repeat count nothing.
        assert_eq!(drops.on_arrival(None), 0);
        assert_eq!(drops.on_arrival(Some(3_602)), 0);
        assert_eq!(drops.on_arrival(Some(3_603)), 0);
    }

    #[test]
    fn decode_timer_matches_pts_and_evicts_old_entries() {
        let mut starts = DecodeStarts::default();
        let first = Instant::now();
        starts.record(7, first);
        assert_eq!(starts.take(7), Some(first));
        assert_eq!(starts.take(7), None);

        for pts in 0..=(DECODE_TIMER_CAPACITY as u64) {
            starts.record(pts, Instant::now());
        }
        assert!(starts.by_pts.len() <= DECODE_TIMER_CAPACITY);
        assert_eq!(starts.take(0), None);
        assert!(starts.take(DECODE_TIMER_CAPACITY as u64).is_some());
    }

    #[test]
    fn abs_capture_time_id_comes_from_the_offer_not_from_a_constant() {
        // Reading a guessed id would reinterpret whatever other extension occupies that slot as an
        // NTP-64 capture time, producing a plausible-looking fabricated latency number.
        let offer = "v=0\r\n\
                     m=video 9 UDP/TLS/RTP/SAVPF 96\r\n\
                     a=extmap:3 urn:ietf:params:rtp-hdrext:sdes:mid\r\n\
                     a=extmap:11 http://www.webrtc.org/experiments/rtp-hdrext/abs-capture-time\r\n";
        assert_eq!(abs_capture_time_ext_id(offer), Some(11));

        // Session-level declarations (before the first m= line) apply to every media section.
        let session_level = "v=0\r\n\
                             a=extmap:7 http://www.webrtc.org/experiments/rtp-hdrext/abs-capture-time\r\n\
                             m=video 9 UDP/TLS/RTP/SAVPF 96\r\n";
        assert_eq!(abs_capture_time_ext_id(session_level), Some(7));

        // `a=extmap:<id>/<direction>` is legal and must still parse.
        let directional = "m=video 9 UDP/TLS/RTP/SAVPF 96\r\n\
                           a=extmap:9/recvonly http://www.webrtc.org/experiments/rtp-hdrext/abs-capture-time\r\n";
        assert_eq!(abs_capture_time_ext_id(directional), Some(9));
    }

    #[test]
    fn abs_capture_time_id_is_absent_when_the_sender_did_not_offer_it() {
        // No extension at all: the correct answer is "unmeasurable", not "assume 6".
        let no_ext =
            "v=0\r\nm=video 9 UDP/TLS/RTP/SAVPF 96\r\na=extmap:6 urn:3gpp:video-orientation\r\n";
        assert_eq!(abs_capture_time_ext_id(no_ext), None);

        // Declared only on another media section — it does not apply to video.
        let audio_only = "v=0\r\n\
                          m=audio 9 UDP/TLS/RTP/SAVPF 111\r\n\
                          a=extmap:5 http://www.webrtc.org/experiments/rtp-hdrext/abs-capture-time\r\n\
                          m=video 9 UDP/TLS/RTP/SAVPF 96\r\n";
        assert_eq!(abs_capture_time_ext_id(audio_only), None);

        // Two-byte-header ids cannot be read by `extension_onebyte_header`; treat as absent rather
        // than truncating the cast and reading a different extension.
        let two_byte = "m=video 9 UDP/TLS/RTP/SAVPF 96\r\n\
                        a=extmap:240 http://www.webrtc.org/experiments/rtp-hdrext/abs-capture-time\r\n";
        assert_eq!(abs_capture_time_ext_id(two_byte), None);
    }

    /// The capsfilter must let a 10-bit stream negotiate. Hard-coding NV12, as it previously did,
    /// meant a P010 decoder output failed negotiation and killed the session outright (MED-09).
    #[cfg(not(target_os = "android"))]
    #[test]
    fn decoded_caps_accept_8_bit_and_10_bit() {
        initialize_gstreamer().unwrap();
        let caps = decoded_video_caps();
        for format in ["NV12", "P010_10LE"] {
            let offered = gst::Caps::builder("video/x-raw")
                .field("format", format)
                .build();
            assert!(
                caps.can_intersect(&offered),
                "decoded caps must accept {format}: {caps}"
            );
        }
        // A format the software fallback and the shader genuinely cannot handle stays rejected,
        // rather than being accepted and then mis-rendered.
        let rgb = gst::Caps::builder("video/x-raw")
            .field("format", "RGB")
            .build();
        assert!(!caps.can_intersect(&rgb), "decoded caps must reject RGB");
    }

    #[test]
    fn capture_times_stay_bounded_and_drain_by_pts() {
        let mut times = CaptureTimes::default();
        for pts in 0..(CAPTURE_TIME_CAPACITY as u64 + 32) {
            times.record(pts, pts + 1_000);
        }
        assert!(
            times.by_pts.len() <= CAPTURE_TIME_CAPACITY,
            "the capture-time map must not grow without bound over a long session"
        );
        // The most recent entry is still there and drains exactly once.
        let newest = CAPTURE_TIME_CAPACITY as u64 + 31;
        assert_eq!(times.take(newest), Some(newest + 1_000));
        assert_eq!(times.take(newest), None);
    }

    /// Exercises the exact dynamic-pad callback body that previously unwound through GObject and
    /// aborted the whole app. Element/property drift must surface as a normal test failure.
    /// #42: a keyframe request leaves the branch as an upstream all-headers `GstForceKeyUnit`
    /// on the pad webrtcbin feeds it from, where its RTP session turns it into an RTCP PLI/FIR.
    #[test]
    fn a_keyframe_request_reaches_the_rtp_source_as_force_key_unit() {
        if skip_without_hardware_decode(
            "a_keyframe_request_reaches_the_rtp_source_as_force_key_unit",
        ) {
            return;
        }
        initialize_gstreamer().unwrap();
        let seen = Arc::new(Mutex::new(Vec::<bool>::new()));
        let source_seen = seen.clone();
        let pipeline = gst::Pipeline::new();
        let source = gst::Pad::builder(gst::PadDirection::Src)
            .event_function(move |_pad, _parent, event| {
                if let Ok(request) = gst_video::UpstreamForceKeyUnitEvent::parse(&event) {
                    source_seen.lock().unwrap().push(request.all_headers);
                }
                true
            })
            .build();
        let (fatal_tx, _fatal_rx) = mpsc::unbounded_channel();
        let flow = attach_video_branch(
            &pipeline,
            &source,
            VideoCodec::H264,
            PresentPacer::default(),
            VideoBranchInstrumentation {
                latency: Arc::new(Mutex::new(LatencyInstrument::new())),
                cpu_maps: Arc::new(AtomicU64::new(0)),
                telemetry: None,
                native_surface_supported: true,
                abs_capture_time_ext_id: Arc::new(AtomicU32::new(ABS_CAPTURE_TIME_EXT_ABSENT)),
            },
            fatal_tx,
        )
        .unwrap();
        assert_eq!(flow.reading(), FlowReading::default());
        // Pads are flushing until activated, as they are in a playing pipeline.
        source.set_active(true).unwrap();
        let depay = pipeline.by_name("video-depayloader").unwrap();
        depay.static_pad("sink").unwrap().set_active(true).unwrap();
        assert!(flow.request_keyframe(), "handled upstream");
        assert_eq!(
            *seen.lock().unwrap(),
            vec![true],
            "one request, all headers"
        );
    }

    #[test]
    fn video_branches_build_without_panicking() {
        // The branch links `vtdec_hw` to a caps-filtered parser output, and that link is only
        // negotiable when a hardware decoder exists to advertise caps.
        if skip_without_hardware_decode("video_branches_build_without_panicking") {
            return;
        }
        initialize_gstreamer().unwrap();
        for codec in [VideoCodec::H264, VideoCodec::H265, VideoCodec::Av1] {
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
            )
            .unwrap();

            let depay = pipeline.by_name("video-depayloader").unwrap();
            let decoder = pipeline.by_name("video-decoder").unwrap();
            let queue = pipeline.by_name("decoded-video-queue").unwrap();
            assert_eq!(
                source.peer().unwrap(),
                depay.static_pad("sink").unwrap(),
                "the leaky queue must not receive fragment-level RTP"
            );
            assert_eq!(
                decoder.static_pad("src").unwrap().peer().unwrap(),
                queue.static_pad("sink").unwrap(),
                "the bounded queue must drop only complete decoded frames"
            );
        }
    }

    /// The guard alone, which needs no decoder: what passes it, before the format and after.
    #[test]
    fn nothing_reaches_the_parser_before_its_format() {
        initialize_gstreamer().unwrap();
        let parser = gst::ElementFactory::make("h265parse").build().unwrap();
        keep_back_until_the_format_is_known(&parser);
        let sink = gst::ElementFactory::make("fakesink")
            .property("async", false)
            .build()
            .unwrap();
        let pipeline = gst::Pipeline::new();
        pipeline.add_many([&parser, &sink]).unwrap();
        parser.link(&sink).unwrap();
        pipeline.set_state(gst::State::Playing).unwrap();
        // A probe behind the guard's: it sees what the guard lets through.
        let passed = Arc::new(Mutex::new((0, 0)));
        let probe_passed = passed.clone();
        let into = parser.static_pad("sink").unwrap();
        into.add_probe(
            gst::PadProbeType::EVENT_DOWNSTREAM | gst::PadProbeType::BUFFER,
            move |_pad, info| {
                let mut passed = probe_passed.lock().unwrap();
                match &info.data {
                    Some(gst::PadProbeData::Buffer(_)) => passed.0 += 1,
                    Some(gst::PadProbeData::Event(event)) => {
                        passed.1 += u32::from(event.type_() == gst::EventType::Gap);
                    }
                    _ => {}
                }
                gst::PadProbeReturn::Ok
            },
        );
        let stream = include_bytes!("../../fixtures/decode/hevc-main-1080.h265");
        let send = || {
            into.chain(gst::Buffer::from_slice(stream)).unwrap();
            into.send_event(gst::event::Gap::new(gst::ClockTime::ZERO, None));
            *passed.lock().unwrap()
        };
        let segment = gst::FormattedSegment::<gst::ClockTime>::new();
        into.send_event(gst::event::StreamStart::new("video"));
        into.send_event(gst::event::Segment::new(&segment));
        assert_eq!(send(), (0, 0), "no caps");
        let src = parser.static_pad("src").unwrap();
        assert_eq!(src.current_caps(), None, "a format was made up");

        let caps = gst::Caps::builder("video/x-h265")
            .field("stream-format", "byte-stream")
            .field("alignment", "au")
            .build();
        into.send_event(gst::event::Caps::new(&caps));
        into.send_event(gst::event::Gap::new(gst::ClockTime::ZERO, None));
        assert_eq!(*passed.lock().unwrap(), (0, 0), "caps, and no picture yet");
        assert_eq!(src.current_caps(), None, "a format was made up");
        assert_eq!(send(), (1, 1), "the picture, and a gap after it");
        let named = src.current_caps().unwrap();
        assert_eq!(named.structure(0).unwrap().get::<i32>("width"), Ok(1920));
        pipeline.set_state(gst::State::Null).unwrap();
    }

    #[test]
    fn negotiated_video_codec_comes_from_rtp_caps() {
        initialize_gstreamer().unwrap();
        for (encoding, expected) in [
            ("H264", VideoCodec::H264),
            ("H265", VideoCodec::H265),
            ("HEVC", VideoCodec::H265),
            ("AV1", VideoCodec::Av1),
        ] {
            let caps = gst::Caps::builder("application/x-rtp")
                .field("media", "video")
                .field("encoding-name", encoding)
                .build();
            assert_eq!(video_codec_from_caps(&caps).unwrap(), expected);
        }

        let unsupported = gst::Caps::builder("application/x-rtp")
            .field("media", "video")
            .field("encoding-name", "VP9")
            .build();
        assert!(video_codec_from_caps(&unsupported).is_err());
    }

    /// A headless run holds its opening target rather than adapting on the submit cadence.
    ///
    /// **This test previously asserted the opposite**, and that expectation was the bug. The
    /// reasoning was that a flat trajectory is "an absence of evidence that reads like a
    /// decision", so the controller should be given *something* — and the submit cadence was what
    /// there was. But a decode-arrival cadence is not a presentation cadence: on a real link its
    /// σ ran to ~30 ms against the controller's 18 ms degraded threshold, so the trajectory it
    /// produced was not adaptation, it was a climb to the 150 ms cap on a clean link
    /// (accreleus/photon#161). A flat line at `playout0` is the honest record for a run that
    /// presents nothing; the misleading trajectory was the one that moved.
    ///
    /// The fallback series itself is unchanged and still reported — it is the only cadence a
    /// headless run has, `PresentSubmitIntervalMs` carries it, and freezes still flow from it.
    #[test]
    fn a_headless_run_holds_its_target_instead_of_adapting_on_submit_cadence() {
        let health = PresentHealth::default();
        assert_eq!(health.series(), PresentSeries::None);
        assert_eq!(
            health.drain().present_sigma_ms,
            None,
            "nothing recorded yet is not evidence of smoothness"
        );

        let mut controller = PlayoutController::new(crate::playout::DEFAULT_PLAYOUT_MS);
        let mut elapsed = Duration::ZERO;
        for _ in 0..4 {
            // A spread wide enough to have read as "degraded" on the old path.
            for interval in [10.0, 30.0, 12.0, 28.0] {
                for _ in 0..15 {
                    health.record_submit_interval(interval);
                }
            }
            elapsed += crate::playout::EVAL_INTERVAL;
            controller.sample(health.drain());
            controller.evaluate(elapsed);
        }

        assert_eq!(health.series(), PresentSeries::SubmitFallback);
        assert_eq!(
            controller.target_ms(),
            crate::playout::DEFAULT_PLAYOUT_MS,
            "no presentation cadence means no adaptation, in either direction"
        );
    }

    /// The safety net for a client with no scanout series: a freeze still re-inflates.
    ///
    /// A headless harness run, an unmapped window, a compositor that reports no presentation
    /// time. Withholding freezes as well as σ would leave such a run's controller unable to react
    /// to anything at all — which is why the gate is on σ alone.
    #[test]
    fn a_freeze_on_the_fallback_still_re_inflates_the_buffer() {
        let health = PresentHealth::default();
        let mut controller = PlayoutController::new(crate::playout::DEFAULT_PLAYOUT_MS);

        for _ in 0..12 {
            health.record_submit_interval(16.7);
        }
        health.record_submit_interval(500.0);

        let sample = health.drain();
        assert_eq!(sample.present_sigma_ms, None, "still no σ from this series");
        assert!(sample.freezes > 0, "but the stall is reported");

        controller.sample(sample);
        let change = controller
            .evaluate(crate::playout::EVAL_INTERVAL)
            .expect("a freeze must move the target");
        assert!(
            change.to_ms > crate::playout::DEFAULT_PLAYOUT_MS,
            "and it must move upward: {} -> {}",
            change.from_ms,
            change.to_ms
        );
    }

    /// The submit fallback carries freezes but not sigma.
    ///
    /// Sigma from decode arrivals is not presentation jitter and pins the controller at its cap
    /// (#161); a freeze is a freeze on either series, and on Linux -- where no scanout series
    /// exists at all -- it is the only signal the controller will ever get.
    #[test]
    fn the_submit_fallback_withholds_sigma_but_reports_freezes() {
        let health = PresentHealth::default();
        // A spread whose σ is ~21 ms — past the controller's 18 ms degraded threshold, so this is
        // a window that *would* have inflated the buffer had it been allowed through. (Mean 25 ms
        // keeps every interval under the 3× freeze threshold, so nothing here is a freeze yet.)
        for interval in [5.0, 45.0, 5.0, 45.0, 5.0, 45.0, 5.0, 45.0, 5.0] {
            health.record_submit_interval(interval);
        }
        // Now a genuine stall: far beyond max(3 × mean, mean + 150 ms).
        health.record_submit_interval(400.0);

        let sample = health.drain();

        assert_eq!(
            sample.present_sigma_ms, None,
            "a decode-arrival cadence is not present-interval sigma"
        );
        assert_eq!(
            sample.freezes, 1,
            "but frames demonstrably stopped arriving, and the controller must still hear it"
        );
    }

    /// A scanout window reports sigma, because that is what the controller's threshold was
    /// written against.
    #[cfg(any(target_os = "macos", target_os = "ios", target_os = "tvos"))]
    #[test]
    fn a_scanout_window_reports_its_sigma() {
        let health = PresentHealth::default();
        for interval in [16.0, 17.0, 16.0, 18.0, 16.0, 17.0] {
            health.record_scanout_interval(interval);
        }

        let sample = health.drain();

        let sigma = sample.present_sigma_ms.expect("a scanout window has sigma");
        assert!(
            sigma > 0.0 && sigma < 5.0,
            "a vsync-locked cadence has a small but non-zero sigma: {sigma}"
        );
        assert_eq!(sample.freezes, 0);
    }

    /// The first scanout latches the series, and sigma starts flowing from the window after it.
    ///
    /// The decision is taken inside `drain` under the same lock that clears the window, so a
    /// scanout arriving mid-drain cannot have a fallback window labelled as a scanout one.
    #[cfg(any(target_os = "macos", target_os = "ios", target_os = "tvos"))]
    #[test]
    fn the_first_scanout_switches_the_series_without_relabelling_the_window_before_it() {
        let health = PresentHealth::default();
        for interval in [10.0, 30.0, 12.0, 28.0] {
            health.record_submit_interval(interval);
        }
        assert_eq!(health.drain().present_sigma_ms, None, "still the fallback");

        health.record_scanout_interval(16.0);
        health.record_scanout_interval(17.0);
        health.record_scanout_interval(16.0);

        assert!(
            health.drain().present_sigma_ms.is_some(),
            "once a scanout has been seen, its window is the controller's evidence"
        );
    }

    /// Submit intervals recorded after a scanout are ignored outright, so a late fallback cannot
    /// dilute the real series.
    #[cfg(any(target_os = "macos", target_os = "ios", target_os = "tvos"))]
    #[test]
    fn submit_intervals_after_a_scanout_are_dropped() {
        let health = PresentHealth::default();
        health.record_scanout_interval(16.0);
        health.record_scanout_interval(17.0);
        health.record_submit_interval(400.0);

        assert_eq!(health.series(), PresentSeries::Scanout);
        let sample = health.drain();
        assert_eq!(
            sample.freezes, 0,
            "a submit interval after the latch is not evidence about the screen"
        );

        // Non-vacuous only against the control: the same 400 ms gap on the *scanout* series, with
        // the same cadence behind it, does count. Without this the assertion above would pass on
        // a build that had never implemented the latch at all, because eight samples are needed
        // before any interval can be a freeze.
        let control = PresentHealth::default();
        for _ in 0..10 {
            control.record_scanout_interval(16.0);
        }
        control.record_scanout_interval(400.0);
        assert_eq!(
            control.drain().freezes,
            1,
            "the same gap on the real series is a freeze, so the zero above is the latch working"
        );
    }
}
