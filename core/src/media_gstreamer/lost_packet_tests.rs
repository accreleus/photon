//! Packets lost before the first picture (#474), through the real depayloader, parser and
//! `vtdec_hw`: whether the session goes on, and whether the next keyframe brings the picture.
//!
//! On macOS alone. The fault is in what Apple's decoders ask the depayloader for (`hvc1` and `avc`,
//! whole pictures with the parameter sets beside them); a decoder that takes Annex B gets its format
//! before the first packet. What the guard lets through is tested on every platform in [`super::video`].

use super::pipeline::attach_bus_watch;
use super::tests::skip_without_hardware_decode;
use super::video::*;
use super::*;

/// The NAL units of a fixture, and whether each one begins a picture.
fn nal_units(codec: VideoCodec) -> Vec<(&'static [u8], bool)> {
    let (stream, header): (&[u8], usize) = match codec {
        VideoCodec::H264 => (
            include_bytes!("../../fixtures/decode/h264-main-1080.h264"),
            1,
        ),
        _ => (
            include_bytes!("../../fixtures/decode/hevc-main-1080.h265"),
            2,
        ),
    };
    let starts: Vec<usize> = (0..stream.len() - 3)
        .filter(|&at| stream[at..at + 3] == [0, 0, 1])
        .collect();
    let ends = starts.iter().skip(1).copied().chain([stream.len()]);
    starts
        .iter()
        .zip(ends)
        .map(|(&start, end)| {
            let mut unit = &stream[start + 3..end];
            while let [rest @ .., 0] = unit {
                unit = rest;
            }
            let slice = match codec {
                VideoCodec::H264 => matches!(unit[0] & 31, 1 | 5),
                _ => (unit[0] >> 1) & 63 < 32,
            };
            (unit, slice && unit[header] & 0x80 != 0)
        })
        .collect()
}

/// What a host's offer says of the format, beside the codec.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Offer {
    /// Nothing: the parameter sets are only in the stream.
    Bare,
    /// H.265's parameter sets (`sprop-vps` and the two others), as Quasar's offers have them.
    ParameterSets,
}

/// A video branch that runs.
struct Branch {
    pipeline: gst::Pipeline,
    /// The pad its packets come in by.
    source: gst::Pad,
    flow: VideoFlow,
    /// What ends its session.
    fatal: mpsc::UnboundedReceiver<FatalReason>,
    /// Requests for a keyframe that reached the packets' source, and whether each one asked for the
    /// parameter sets.
    asked: Arc<Mutex<Vec<bool>>>,
}

impl Drop for Branch {
    fn drop(&mut self) {
        let _ = self.pipeline.set_state(gst::State::Null);
    }
}

impl Branch {
    /// Why the session ended, if it did.
    fn ended(&mut self) -> Option<String> {
        let reason = self.fatal.try_recv().ok()?;
        Some(reason.message().to_owned())
    }

    /// The format the parser has named.
    fn width(&self) -> Option<i32> {
        let parser = self.pipeline.by_name("video-parser").unwrap();
        let caps = parser.static_pad("src").unwrap().current_caps()?;
        caps.structure(0)?.get("width").ok()
    }
}

fn playing_branch(codec: VideoCodec, offer: Offer) -> Branch {
    let pipeline = gst::Pipeline::new();
    let asked = Arc::new(Mutex::new(Vec::new()));
    let source_asked = asked.clone();
    let source = gst::Pad::builder(gst::PadDirection::Src)
        .event_function(move |_pad, _parent, event| {
            if let Ok(request) = gst_video::UpstreamForceKeyUnitEvent::parse(&event) {
                source_asked.lock().unwrap().push(request.all_headers);
            }
            true
        })
        .build();
    let (fatal_tx, fatal_rx) = mpsc::unbounded_channel();
    attach_bus_watch(
        &pipeline,
        PeerConnectionId::Video,
        fatal_tx.clone(),
        Arc::default(),
        Arc::default(),
        Arc::default(),
    )
    .unwrap();
    let instrumentation = VideoBranchInstrumentation {
        latency: Arc::new(Mutex::new(LatencyInstrument::new())),
        cpu_maps: Arc::new(AtomicU64::new(0)),
        telemetry: None,
        native_surface_supported: true,
        abs_capture_time_ext_id: Arc::new(AtomicU32::new(ABS_CAPTURE_TIME_EXT_ABSENT)),
    };
    let pacer = PresentPacer::default();
    let flow =
        attach_video_branch(&pipeline, &source, codec, pacer, instrumentation, fatal_tx).unwrap();
    pipeline.set_state(gst::State::Playing).unwrap();
    source.set_active(true).unwrap();
    let caps = gst::Caps::builder("application/x-rtp")
        .field("media", "video")
        .field("clock-rate", 90_000)
        .field("encoding-name", codec.label())
        .field("payload", 96);
    let caps = match offer {
        Offer::Bare => caps,
        Offer::ParameterSets => ["sprop-vps", "sprop-sps", "sprop-pps"]
            .into_iter()
            .zip(nal_units(codec))
            .fold(caps, |caps, (name, (unit, _))| {
                caps.field(name, gst::glib::base64_encode(unit).as_str())
            }),
    };
    let caps = caps.build();
    let segment = gst::FormattedSegment::<gst::ClockTime>::new();
    assert!(source.push_event(gst::event::StreamStart::new("video")));
    assert!(source.push_event(gst::event::Caps::new(&caps)));
    assert!(source.push_event(gst::event::Segment::new(&segment)));
    Branch {
        pipeline,
        source,
        flow,
        fatal: fatal_rx,
        asked,
    }
}

/// A NAL unit in one RTP packet, of the picture with this number.
fn packet(sequence: u16, picture: u32, unit: &[u8], ends_picture: bool) -> gst::Buffer {
    let marker = if ends_picture { 0x80 } else { 0 };
    let mut packet = vec![0x80, 96 | marker];
    packet.extend(sequence.to_be_bytes());
    packet.extend((picture * 1_500).to_be_bytes());
    packet.extend(7u32.to_be_bytes());
    packet.extend(unit);
    let mut buffer = gst::Buffer::from_mut_slice(packet);
    let time = gst::ClockTime::from_useconds(u64::from(picture) * 16_667);
    buffer.get_mut().unwrap().set_pts(time);
    buffer
}

/// What the jitter buffer says of a packet that did not come.
fn lost(sequence: u16) -> gst::Event {
    gst::event::CustomDownstream::new(
        gst::Structure::builder("GstRTPPacketLost")
            .field("seqnum", u32::from(sequence))
            .field("timestamp", gst::ClockTime::ZERO)
            .field("duration", gst::ClockTime::from_mseconds(16))
            .field("retry", 0u32)
            .build(),
    )
}

/// The RTP payloads of a fixture, its large units in fragments, with each one's picture and
/// whether it ends that picture.
fn payloads(codec: VideoCodec) -> Vec<(Vec<u8>, u32, bool)> {
    const FRAGMENT: usize = 150;
    let mut payloads = Vec::new();
    let mut picture = 0;
    for (unit, is_picture) in nal_units(codec) {
        if unit.len() <= FRAGMENT {
            payloads.push((unit.to_vec(), picture, is_picture));
        } else {
            // FU-A (RFC 6184, 5.8) and FU (RFC 7798, 4.4.3): the type moves into a header of
            // its own, behind a start and an end bit.
            let (header, body) = unit.split_at(if codec == VideoCodec::H264 { 1 } else { 2 });
            let last = body.len().div_ceil(FRAGMENT) - 1;
            for (at, part) in body.chunks(FRAGMENT).enumerate() {
                let bits = u8::from(at == 0) << 7 | u8::from(at == last) << 6;
                let mut payload = match header {
                    [one] => vec![one & 0xe0 | 28, bits | one & 31],
                    _ => vec![
                        header[0] & 0x81 | 49 << 1,
                        header[1],
                        bits | (header[0] >> 1) & 63,
                    ],
                };
                payload.extend(part);
                payloads.push((payload, picture, is_picture && at == last));
            }
        }
        picture += u32::from(is_picture);
    }
    payloads
}

/// H.264 and H.265 in hardware: the tests here need both.
fn skip(test: &str) -> bool {
    if skip_without_hardware_decode(test) {
        return true;
    }
    let hevc = platform::hardware_decode_supported(*b"hvc1");
    if !hevc {
        crate::log_line!("SKIP {test}: no hardware H.265 decode on this machine");
    }
    !hevc
}

/// No lost packet ends the session: every packet and every two of a stream, and none. Without the
/// guard one case does: H.265 with no parameter sets in the offer, when the first packet, the VPS, is
/// lost with one of the last three.
#[test]
fn no_lost_packet_ends_the_session() {
    if skip("no_lost_packet_ends_the_session") {
        return;
    }
    initialize_gstreamer().unwrap();
    for (codec, offer) in [
        (VideoCodec::H264, Offer::Bare),
        (VideoCodec::H265, Offer::Bare),
        (VideoCodec::H265, Offer::ParameterSets),
    ] {
        let payloads = payloads(codec);
        let pairs = (0..payloads.len()).flat_map(|a| (a..payloads.len()).map(move |b| [a, b]));
        let nothing = [usize::MAX; 2];
        let mut ends = Vec::new();
        for missing in std::iter::once(nothing).chain(pairs) {
            let mut branch = playing_branch(codec, offer);
            let parser = branch.pipeline.by_name("video-parser").unwrap();
            // With the parameter sets offered, the format is known before the first packet, and no
            // packet is needed for it.
            let named = parser.static_pad("sink").unwrap().has_current_caps();
            assert_eq!(named, offer == Offer::ParameterSets, "{codec:?}");
            let mut reason = None;
            for (at, (payload, picture, ends_picture)) in payloads.iter().enumerate() {
                let sequence = at as u16 + 1;
                if missing.contains(&at) {
                    branch.source.push_event(lost(sequence));
                } else {
                    // What the decoder thinks of a broken picture is not the question.
                    let packet = packet(sequence, *picture, payload, *ends_picture);
                    let _ = branch.source.push(packet);
                }
                // An ended session's pipeline takes nothing more, and would hold this thread.
                reason = branch.ended();
                if reason.is_some() {
                    break;
                }
            }
            let width = branch.width();
            if missing == nothing {
                assert_eq!(width, Some(1920), "{codec:?} {offer:?}");
                assert!(
                    branch.flow.reading().access_units > 0,
                    "{codec:?} {offer:?}"
                );
            }
            if reason.is_some() || !matches!(width, None | Some(1920)) {
                ends.push((missing, width, reason));
            }
        }
        assert!(ends.is_empty(), "{codec:?} {offer:?}: {ends:#?}");
    }
}

/// The VPS is lost, and any other packet with it: the next whole keyframe brings the picture back.
#[test]
fn the_next_keyframe_brings_the_picture_back() {
    if skip("the_next_keyframe_brings_the_picture_back") {
        return;
    }
    initialize_gstreamer().unwrap();
    let payloads = payloads(VideoCodec::H265);
    let pictures = payloads.last().unwrap().1 + 1;
    for other in 1..payloads.len() {
        let mut branch = playing_branch(VideoCodec::H265, Offer::Bare);
        for at in 0..2 * payloads.len() {
            let (payload, picture, ends_picture) = &payloads[at % payloads.len()];
            let round = (at / payloads.len()) as u32;
            let sequence = at as u16 + 1;
            if at == 0 || at == other {
                branch.source.push_event(lost(sequence));
            } else {
                let picture = picture + round * pictures;
                let packet = packet(sequence, picture, payload, *ends_picture);
                let _ = branch.source.push(packet);
            }
            assert_eq!(branch.ended(), None, "without 0 and {other}");
        }
        // The decoder may keep pictures back until the end, and answers on a thread of its own.
        branch.source.push_event(gst::event::Eos::new());
        let until = Instant::now() + Duration::from_secs(5);
        while branch.flow.reading().decoded == 0 && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(2));
        }
        let decoded = branch.flow.reading().decoded;
        assert!(decoded > 0, "no picture without 0 and {other}");
    }
}

/// A format that never comes ends nothing here, and none is made up. A keyframe is asked for at once,
/// with its parameter sets, and not for every picture. If none comes the launch ends at the player's
/// own deadline, which asks no pipeline (`connected_but_never_decoding_is_a_decode_failure`).
#[test]
fn a_format_that_does_not_come_is_asked_for() {
    if skip("a_format_that_does_not_come_is_asked_for") {
        return;
    }
    initialize_gstreamer().unwrap();
    let mut branch = playing_branch(VideoCodec::H265, Offer::Bare);
    let mut sequence = 0;
    let start = Instant::now();
    for picture in 0..10 {
        // One picture with everything it needs but the VPS.
        let units = nal_units(VideoCodec::H265).into_iter().skip(1).take(4);
        for (unit, ends_picture) in units {
            sequence += 1;
            let packet = packet(sequence, picture, unit, ends_picture);
            let _ = branch.source.push(packet);
        }
        sequence += 1;
        branch.source.push_event(lost(sequence));
        assert_eq!(branch.ended(), None, "the engine ended the session");
        assert_eq!(branch.width(), None, "a format was made up");
    }
    let reading = branch.flow.reading();
    assert_eq!((reading.rtp_packets, reading.access_units), (40, 0));
    let asked = branch.asked.lock().unwrap().clone();
    let most = 1 + start.elapsed().as_millis() / FORMAT_ASKED_EVERY.as_millis();
    assert!(
        !asked.is_empty() && asked.iter().all(|sets| *sets),
        "{asked:?}"
    );
    assert!(asked.len() as u128 <= most, "{asked:?}, at most {most}");
}
