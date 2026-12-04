//! Small real-decode probes through the session's parser, decoder and native surface handoff.
//! Fixture success proves format/size acceptance, not sustained frame-rate certification.
use super::apple::*;
use super::{initialize_gstreamer, VideoCodec};
use crate::capability::DecodeCodec;
use gst::prelude::*;
use std::sync::Mutex;

#[derive(Clone, Default)]
pub(crate) struct Evidence {
    pub h264: Option<DecodeCodec>,
    pub hevc: Option<DecodeCodec>,
}

impl Evidence {
    fn is_empty(&self) -> bool {
        self.h264.is_none() && self.hevc.is_none()
    }
}

/// Probe once and keep a result that found a decoder; an empty result is retried on the next
/// call rather than disabling decode for the life of the process (see
/// [`crate::capability::cache_unless_empty`]).
pub(crate) fn evidence() -> Evidence {
    static RESULT: Mutex<Option<Evidence>> = Mutex::new(None);
    crate::capability::cache_unless_empty(&RESULT, Evidence::is_empty, probe)
}

fn decode(
    codec: VideoCodec,
    bytes: &'static [u8],
    height: u32,
    require_zero_copy: bool,
) -> anyhow::Result<()> {
    decode_sizes(codec, bytes.to_vec(), &[height], require_zero_copy)
}

fn decode_sizes(
    codec: VideoCodec,
    bytes: Vec<u8>,
    heights: &[u32],
    require_zero_copy: bool,
) -> anyhow::Result<()> {
    initialize_gstreamer()?;
    let pipeline = gst::Pipeline::new();
    let source = gst_app::AppSrc::builder()
        .caps(
            &gst::Caps::builder(if matches!(codec, VideoCodec::H264) {
                "video/x-h264"
            } else {
                "video/x-h265"
            })
            .field("stream-format", "byte-stream")
            .build(),
        )
        .format(gst::Format::Time)
        .build();
    let parser = gst::ElementFactory::make(codec.elements().1)
        .property("config-interval", -1i32)
        .build()?;
    let decoder = make_video_decoder(codec)?;
    let sink = gst_app::AppSink::builder()
        .caps(&decoded_video_caps())
        .sync(false)
        .build();
    let realign = parser_output_caps(codec)
        .map(|caps| {
            gst::ElementFactory::make("capsfilter")
                .property("caps", caps)
                .build()
        })
        .transpose()?;
    let mut elements: Vec<&gst::Element> = vec![source.upcast_ref(), &parser];
    if let Some(filter) = &realign {
        elements.push(filter);
    }
    elements.extend([&decoder, sink.upcast_ref()]);
    pipeline.add_many(elements.iter().copied())?;
    gst::Element::link_many(elements.iter().copied())?;
    let result = (|| {
        pipeline.set_state(gst::State::Playing)?;
        let mut buffer = gst::Buffer::from_slice(bytes);
        buffer.make_mut().set_pts(gst::ClockTime::ZERO);
        source.push_buffer(buffer)?;
        source.end_of_stream()?;
        let mut observed = Vec::new();
        while let Some(sample) = sink.try_pull_sample(gst::ClockTime::from_seconds(3)) {
            let info = decoded_video_info(&sample)?;
            anyhow::ensure!(
                info.width() == info.height() * 16 / 9,
                "decoded aspect differs"
            );
            if require_zero_copy {
                let surface = frame_surface_from_sample(&sample, &info, true)?;
                anyhow::ensure!(surface.is_zero_copy(), "native surface handoff unavailable");
            }
            if observed.last() != Some(&info.height()) {
                observed.push(info.height());
            }
        }
        anyhow::ensure!(sink.is_eos(), "decoder did not finish the short probe");
        anyhow::ensure!(
            observed == heights,
            "decoded sizes {observed:?}, expected {heights:?}"
        );
        Ok(())
    })();
    let _ = pipeline.set_state(gst::State::Null);
    result
}

/// Run one fixture decode and log why it failed, so a device log names the step that broke rather
/// than only showing a codec missing from the evidence line.
fn attempt(
    label: &str,
    codec: VideoCodec,
    bytes: &'static [u8],
    height: u32,
    require_zero_copy: bool,
) -> bool {
    match decode(codec, bytes, height, require_zero_copy) {
        Ok(()) => true,
        Err(error) => {
            crate::log_line!(
                "photon-capability: decode probe {label} {height}p (zero-copy required: \
                 {require_zero_copy}) failed: {error:#}"
            );
            false
        }
    }
}

fn probe() -> Evidence {
    let simulator = cfg!(all(
        any(target_os = "ios", target_os = "tvos"),
        target_env = "sim"
    ));
    let mut result = Evidence::default();
    let h264_hw = hardware_decode_supported(*b"avc1");
    let hevc_hw = hardware_decode_supported(*b"hvc1");
    crate::log_line!(
        "photon-capability: VTIsHardwareDecodeSupported avc1={h264_hw} hvc1={hevc_hw} \
         simulator={simulator}"
    );
    if !h264_hw && !simulator {
        crate::log_line!(
            "photon-capability: H.264 fixture decodes skipped: VideoToolbox reports no avc1 \
             hardware decoder"
        );
    }
    if h264_hw || simulator {
        let mut profiles = Vec::new();
        let mut max_height = 2160;
        for (profile, low, high) in [
            (
                "constrained-baseline",
                include_bytes!("../../fixtures/decode/h264-baseline-1080.h264").as_slice(),
                include_bytes!("../../fixtures/decode/h264-baseline-2160.h264").as_slice(),
            ),
            (
                "main",
                include_bytes!("../../fixtures/decode/h264-main-1080.h264").as_slice(),
                include_bytes!("../../fixtures/decode/h264-main-2160.h264").as_slice(),
            ),
            (
                "high",
                include_bytes!("../../fixtures/decode/h264-high-1080.h264").as_slice(),
                include_bytes!("../../fixtures/decode/h264-high-2160.h264").as_slice(),
            ),
        ] {
            let label = format!("H.264 {profile}");
            if attempt(&label, VideoCodec::H264, low, 1080, !simulator) {
                profiles.push(profile.to_string());
                if simulator || !attempt(&label, VideoCodec::H264, high, 2160, true) {
                    max_height = 1080;
                }
            }
        }
        if !profiles.is_empty() {
            result.h264 = Some(DecodeCodec {
                hw: !simulator,
                profiles,
                levels: vec![],
                max_height,
            });
        }
    }
    if !simulator && !hevc_hw {
        crate::log_line!(
            "photon-capability: HEVC fixture decodes skipped: VideoToolbox reports no hvc1 \
             hardware decoder"
        );
    }
    if !simulator
        && hevc_hw
        && attempt(
            "HEVC main",
            VideoCodec::H265,
            include_bytes!("../../fixtures/decode/hevc-main-1080.h265"),
            1080,
            true,
        )
    {
        let max_height = if attempt(
            "HEVC main",
            VideoCodec::H265,
            include_bytes!("../../fixtures/decode/hevc-main-2160.h265"),
            2160,
            true,
        ) {
            2160
        } else {
            1080
        };
        result.hevc = Some(DecodeCodec {
            hw: true,
            profiles: vec!["main".into()],
            levels: vec![],
            max_height,
        });
    }
    crate::log_line!(
        "photon-capability: real decoder evidence h264={:?} hevc={:?} simulator={simulator}",
        result.h264,
        result.hevc
    );
    result
}

#[cfg(test)]
mod tests {
    #[test]
    #[ignore = "requires an Apple hardware decoder"]
    fn in_band_resize_keeps_the_same_decoder_pipeline() {
        for (codec, low, high) in [
            (
                super::VideoCodec::H264,
                include_bytes!("../../fixtures/decode/h264-high-1080.h264").as_slice(),
                include_bytes!("../../fixtures/decode/h264-high-2160.h264").as_slice(),
            ),
            (
                super::VideoCodec::H265,
                include_bytes!("../../fixtures/decode/hevc-main-1080.h265").as_slice(),
                include_bytes!("../../fixtures/decode/hevc-main-2160.h265").as_slice(),
            ),
        ] {
            super::decode_sizes(codec, [low, high, low].concat(), &[1080, 2160, 1080], true)
                .unwrap();
        }
    }

    #[test]
    #[ignore = "requires an Apple hardware decoder; run explicitly as a probe"]
    fn packaged_decoder_fixtures_produce_native_frames() {
        let evidence = super::evidence();
        assert!(
            evidence.h264.is_some(),
            "H264 probe must produce native frames on this validation Mac"
        );
    }
}
