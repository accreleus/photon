//! Android's video branch: `depayloader -> parser -> appsink`. The appsink hands each access unit to
//! the decoder's rules on the pipeline's streaming thread; the frame comes out on the codec thread
//! ([`super::codec`]).

use super::*;
use crate::media_android::access_unit::AccessUnit;
use crate::media_android::decode_loop::Fed;
use crate::media_android::decoder::Host;

/// Build and link the branch on `source`. Counterpart: `video::attach_video_branch`, every other
/// platform's; as there, a codec this device cannot decode is a failure of its own kind.
pub(in crate::media_gstreamer) fn attach_video_branch(
    pipeline: &gst::Pipeline,
    source: &gst::Pad,
    codec: VideoCodec,
    present_pacer: PresentPacer,
    _instrumentation: VideoBranchInstrumentation,
    fatal_tx: mpsc::UnboundedSender<FatalReason>,
) -> anyhow::Result<VideoFlow> {
    let shared = present_pacer
        .shared
        .ok_or_else(|| anyhow::anyhow!("the video branch has no decoder to feed"))?;
    if let Some(reason) = cannot_decode(codec) {
        // Before the caller's own report of this error: the session ends with the first.
        let words = reason.to_string();
        let _ = fatal_tx.send(reason);
        return Err(anyhow::anyhow!(words));
    }
    let unit_codec =
        unit_codec(codec).ok_or_else(|| anyhow::anyhow!("{} has no units", codec.label()))?;

    let (depay_name, parser_name) = codec.elements();
    let depay = gst::ElementFactory::make(depay_name)
        .name("video-depayloader")
        .build()?;
    let parser = gst::ElementFactory::make(parser_name)
        .name("video-parser")
        // The parameter sets ahead of every keyframe: a codec is configured from them, whenever a
        // surface comes.
        .property("config-interval", -1i32)
        .build()?;
    let caps = codec.parser_output_caps();
    let mut sink = gst_app::AppSink::builder()
        .name("video-units")
        // As they come: SurfaceFlinger paces the display.
        .sync(false)
        // Never dropped here. Each is taken before the next one comes.
        .max_buffers(1)
        .enable_last_sample(false);
    if let Some(caps) = &caps {
        sink = sink.caps(caps);
    }
    let sink = sink.build();

    let pad = |element: &gst::Element, name| {
        element
            .static_pad(name)
            .ok_or_else(|| anyhow::anyhow!("{} has no {name} pad", element.name()))
    };
    let depay_sink = pad(&depay, "sink")?;
    let parser_src = pad(&parser, "src")?;
    trace_pad_buffers(source, "incoming RTP packets", 6_000);
    trace_pad_buffers(&parser_src, "parsed access units", 600);
    if codec == VideoCodec::H265 {
        super::super::stream_capture::attach_h265(&parser_src);
    }
    let flow = VideoFlow::with_external_decoder(
        source,
        &parser_src,
        depay_sink.clone(),
        Arc::clone(&shared.decoder.decoded),
        Arc::clone(&shared.decoder.parked),
    );
    let _ = shared.keyframe_pad.set(depay_sink.downgrade());
    // Every keyframe request leaves through this pad, the engine's own as well (its stall watch): the
    // decoder's rules count them all, so that the sender is not asked twice for one.
    let asked = Arc::clone(&shared);
    depay_sink.add_probe(gst::PadProbeType::EVENT_UPSTREAM, move |_pad, info| {
        let keyframe = matches!(
            &info.data,
            Some(gst::PadProbeData::Event(event)) if gst_video::UpstreamForceKeyUnitEvent::parse(event).is_ok()
        );
        if keyframe {
            asked.decoder.asked();
        }
        gst::PadProbeReturn::Ok
    });

    let units = Arc::clone(&shared);
    sink.set_callbacks(
        gst_app::AppSinkCallbacks::builder()
            .new_sample(move |sink| {
                let sample = sink.pull_sample().map_err(|_| gst::FlowError::Eos)?;
                units
                    .stream
                    .get_or_init(|| (codec, sample.caps().and_then(caps_profile)));
                units.take_unit(unit_codec, &sample);
                Ok(gst::FlowSuccess::Ok)
            })
            .build(),
    );

    let branch = [&depay, &parser, sink.upcast_ref()];
    pipeline.add_many(branch)?;
    gst::Element::link_many(branch)?;
    for element in branch {
        element.sync_state_with_parent()?;
    }
    source.link(&depay_sink)?;
    crate::log_line!(
        "photon-gstreamer: video branch attached: {} -> {parser_name} -> {} -> SurfaceView",
        codec.label(),
        video_decoder_name(codec),
    );
    Ok(flow)
}

impl TailShared {
    /// One sample of the parser's, on the streaming thread.
    fn take_unit(&self, codec: UnitCodec, sample: &gst::Sample) {
        let Some(buffer) = sample.buffer() else {
            return;
        };
        let map = buffer.map_readable();
        // Memory that cannot be read is a lost unit: nothing in it says what it was.
        let data = map.as_deref().unwrap_or(&[]);
        let size = sample.caps().and_then(caps_size).unwrap_or((0, 0));
        let read = AccessUnit::read(codec, size, data);
        let pts_ns = buffer.pts().map(|pts| pts.nseconds());
        let discont = map.is_err() || buffer.flags().contains(gst::BufferFlags::DISCONT);
        let fed = self.decoder.offer(data, read, pts_ns, discont);
        if fed == (Fed::Dropped { ask_keyframe: true }) {
            self.request_keyframe();
        }
    }

    /// Ask the sender for a keyframe, as `VideoFlow::request_keyframe` does and from the same pad.
    /// Never with a lock of the decoder's held.
    pub(super) fn send_keyframe_request(&self) {
        let pad = self.keyframe_pad.get().and_then(|pad| pad.upgrade());
        let Some(pad) = pad else {
            return;
        };
        let event = gst_video::UpstreamForceKeyUnitEvent::builder()
            .all_headers(true)
            .build();
        if !pad.push_event(event) {
            crate::log_line!("photon-mediacodec: nobody took the keyframe request");
        }
    }
}

/// H.264's profile in the parser's caps.
fn caps_profile(caps: &gst::CapsRef) -> Option<String> {
    let structure = caps.structure(0)?;
    let h264 = structure.name() == "video/x-h264";
    structure.get("profile").ok().filter(|_| h264)
}

/// The picture's size in the parser's caps.
fn caps_size(caps: &gst::CapsRef) -> Option<(u32, u32)> {
    let structure = caps.structure(0)?;
    let side = |name| u32::try_from(structure.get::<i32>(name).ok()?).ok();
    Some((side("width")?, side("height")?))
}
