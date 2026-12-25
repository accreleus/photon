// Included at the end of the engine tests, after the helpers and macros it uses.
//
// The engine accepts only video codecs the client offered to decode for the session
// (`crate::advertised_codecs`). These run the real `run_engine` against a host that sends offers
// over a real WebSocket, and the real branch builder against a pad, with the offered set as the
// only thing that varies.
//
//   REQUIRE_GST=1 cargo test -p quasar-client-core --features gstreamer-macos --lib media_gstreamer::

use crate::advertised_codecs::fixtures::{video_encodings, video_offer};
use crate::advertised_codecs::{AdvertisedCodecs, OfferRefused};

const OFFERED_CODECS: [&str; 3] = ["H264", "H265", "AV1"];

/// How long the host waits for the engine to answer or to end.
const OFFER_OUTCOME_DEADLINE: Duration = Duration::from_secs(10);

fn offered_only(codec: &str) -> AdvertisedCodecs {
    AdvertisedCodecs {
        h264: codec == "H264",
        hevc: codec == "H265",
        av1: codec == "AV1",
    }
}

fn offered_all_but(codec: &str) -> AdvertisedCodecs {
    AdvertisedCodecs {
        h264: codec != "H264",
        hevc: codec != "H265",
        av1: codec != "AV1",
    }
}

/// What the host received and the engine reported while a run of video offers played.
struct OfferedRun {
    /// The answers the client sent, in order.
    answers: Vec<String>,
    events: Vec<CandidateEvent>,
    /// How the engine ended: by itself, or on the `Stop` sent after the last offer settled.
    ended: anyhow::Result<()>,
}

impl OfferedRun {
    /// The message of the `Failed` event that reports a refused offer, if there was one.
    fn refusal(&self) -> Option<&str> {
        self.events.iter().find_map(|event| match event {
            CandidateEvent::Failed {
                message,
                kind: crate::media_candidate::FailureKind::OfferRefused,
            } => Some(message.as_str()),
            _ => None,
        })
    }
}

/// [`play_offers`], all of them the video peer's.
async fn play_video_offers(advertised: AdvertisedCodecs, offers: &[String]) -> OfferedRun {
    let offers: Vec<_> = offers
        .iter()
        .map(|sdp| (PeerConnectionId::Video, sdp.clone()))
        .collect();
    play_offers(advertised, &offers).await
}

/// How many audio offers the engine has reported as failed. Each report is one diagnostic, and
/// the engine goes on.
fn failed_audio_offers(events: &[CandidateEvent]) -> usize {
    events
        .iter()
        .filter(|event| {
            matches!(event, CandidateEvent::Diagnostic { message }
                if message.starts_with("audio peer failed: the host offered audio"))
        })
        .count()
}

/// Play `offers` as the host's, one after the other, to an engine whose session offered
/// `advertised`. Each is settled (answered, refused, or the engine ended) before the next.
async fn play_offers(
    advertised: AdvertisedCodecs,
    offers: &[(PeerConnectionId, String)],
) -> OfferedRun {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let (command_tx, command_rx) = mpsc::unbounded_channel();
    let (observer, output) = observer_fixture();
    let telemetry = observer.telemetry.clone();
    let mut engine = tokio::spawn(run_engine(
        RunEngineParams {
            connect_url: format!("ws://127.0.0.1:{port}/v1/signal?token=offered-codecs"),
            observer,
            telemetry: Some(telemetry),
            config: crate::media_candidate::CandidateConfig {
                trust: trust(None, true),
                ..crate::media_candidate::CandidateConfig::default()
            },
            reattach: false,
            terms: SessionTerms {
                advertised_codecs: advertised,
                ..SessionTerms::default()
            },
            probe: None,
        },
        signaling_test_sink(),
        command_rx,
    ));

    let (stream, _) = tokio::time::timeout(Duration::from_secs(5), listener.accept())
        .await
        .expect("the engine connects")
        .unwrap();
    let socket = tokio_tungstenite::accept_async(stream).await.unwrap();
    let (mut host_tx, mut host_rx) = socket.split();
    let answers = Arc::new(Mutex::new(Vec::<String>::new()));
    let recorded = answers.clone();
    let reader = tokio::spawn(async move {
        while let Some(Ok(message)) = host_rx.next().await {
            if let Message::Text(text) = message {
                if let Ok(SignalingFrame::Answer { sdp, .. }) = serde_json::from_str(&text) {
                    recorded.lock().unwrap().push(sdp);
                }
            }
        }
    });

    let mut ended = None;
    for (peer, sdp) in offers {
        let settled_offers =
            || answers.lock().unwrap().len() + failed_audio_offers(&output.lock().unwrap().events);
        let before = settled_offers();
        let frame = SignalingFrame::Offer {
            sdp: sdp.clone(),
            pc: Some(*peer),
        };
        host_tx
            .send(Message::Text(serde_json::to_string(&frame).unwrap()))
            .await
            .unwrap();
        let settled = tokio::time::timeout(OFFER_OUTCOME_DEADLINE, async {
            loop {
                if engine.is_finished() {
                    return true;
                }
                if settled_offers() > before {
                    return false;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("the offer is answered or the engine ends");
        if settled {
            ended = Some((&mut engine).await.expect("the engine task does not panic"));
            break;
        }
    }
    let ended = match ended {
        Some(ended) => ended,
        None => {
            command_tx.send(Command::Stop).unwrap();
            tokio::time::timeout(Duration::from_secs(5), engine)
                .await
                .expect("the engine stops when asked")
                .expect("the engine task does not panic")
        }
    };
    let _ = tokio::time::timeout(Duration::from_secs(2), reader).await;
    let answers = answers.lock().unwrap().clone();
    let events = std::mem::take(&mut output.lock().unwrap().events);
    OfferedRun {
        answers,
        events,
        ended,
    }
}

/// H.264, H.265 and AV1, each offered to a client that offered that codec and to one that
/// offered the other two: the first is answered with it, the second is not answered at all and
/// the engine ends with the refusal as its failure.
#[test]
fn a_first_offer_is_answered_only_for_a_codec_this_client_offered() {
    skip_without_element!(
        "a_first_offer_is_answered_only_for_a_codec_this_client_offered",
        "webrtcbin",
    );
    let runtime = tokio::runtime::Runtime::new().unwrap();
    for codec in OFFERED_CODECS {
        let offer = negotiable_offer(&video_offer(&[codec]));

        let run = runtime.block_on(play_video_offers(
            offered_only(codec),
            std::slice::from_ref(&offer),
        ));
        assert_eq!(run.answers.len(), 1, "{codec}: offered, so answered");
        assert_eq!(video_encodings(&run.answers[0]), [codec, "RTX"], "{codec}");
        assert_eq!(run.refusal(), None, "{codec}");
        assert!(run.ended.is_ok(), "{codec}: {:?}", run.ended);

        let run = runtime.block_on(play_video_offers(
            offered_all_but(codec),
            std::slice::from_ref(&offer),
        ));
        let refused = OfferRefused::codec("video", codec).to_string();
        assert!(
            run.answers.is_empty(),
            "{codec}: not offered, so not answered: {:?}",
            run.answers
        );
        assert_eq!(run.refusal(), Some(refused.as_str()), "{codec}");
        assert_eq!(
            run.ended.as_ref().map_err(ToString::to_string),
            Err(refused),
            "{codec}: the engine ends on the refusal"
        );
        assert!(
            !run.events.iter().any(|event| matches!(
                event,
                CandidateEvent::SdpObserved {
                    role: SdpRole::ClientAnswer,
                    ..
                } | CandidateEvent::TrackReady { .. }
                    | CandidateEvent::DecoderObserved { .. }
            )),
            "{codec}: nothing was answered or built: {:?}",
            run.events
        );
    }
}

/// The same rule for an offer that arrives after the first was answered: a later offer for a
/// codec this client offered is answered, one for a codec it did not offer ends the session.
#[test]
fn a_later_offer_is_held_to_the_same_codecs() {
    skip_without_element!("a_later_offer_is_held_to_the_same_codecs", "webrtcbin");
    let runtime = tokio::runtime::Runtime::new().unwrap();
    for codec in OFFERED_CODECS {
        let first = negotiable_offer(&video_offer(&[codec]));
        for later in OFFERED_CODECS {
            let offers = [first.clone(), negotiable_offer(&video_offer(&[later]))];
            let run = runtime.block_on(play_video_offers(offered_only(codec), &offers));
            if later == codec {
                assert_eq!(run.answers.len(), 2, "{codec} then {later}");
                assert_eq!(run.refusal(), None, "{codec} then {later}");
                assert!(run.ended.is_ok(), "{codec} then {later}: {:?}", run.ended);
            } else {
                assert_eq!(
                    run.answers.len(),
                    1,
                    "{codec} then {later}: only the first offer is answered"
                );
                assert_eq!(
                    run.refusal(),
                    Some(OfferRefused::codec("video", later).to_string().as_str()),
                    "{codec} then {later}"
                );
                assert!(run.ended.is_err(), "{codec} then {later}");
            }
        }
    }
}

/// An offer naming several codecs is answered for the ones this client offered and no other:
/// the answer webrtcbin builds names them alone.
#[test]
fn a_mixed_offer_is_answered_with_the_offered_codecs_only() {
    skip_without_element!(
        "a_mixed_offer_is_answered_with_the_offered_codecs_only",
        "webrtcbin",
    );
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let offer = negotiable_offer(&video_offer(&["H265", "H264", "AV1"]));
    for (advertised, expected) in [
        (offered_only("H264"), vec!["H264", "RTX"]),
        (offered_only("AV1"), vec!["AV1", "RTX"]),
        (offered_all_but("AV1"), vec!["H265", "RTX", "H264", "RTX"]),
    ] {
        let run = runtime.block_on(play_video_offers(advertised, std::slice::from_ref(&offer)));
        assert_eq!(run.answers.len(), 1, "{advertised:?}");
        assert_eq!(
            video_encodings(&run.answers[0]),
            expected,
            "{advertised:?}:\n{}",
            run.answers[0]
        );
        for line in run.answers[0].lines().filter(|l| l.starts_with("m=video")) {
            assert_eq!(
                line.split_whitespace().count() - 3,
                expected.len(),
                "{advertised:?}: one format per answered encoding: {line}"
            );
        }
        assert_eq!(run.refusal(), None, "{advertised:?}");
        assert!(run.ended.is_ok(), "{advertised:?}: {:?}", run.ended);
    }
}

/// A video pad whose negotiated caps name `encoding`.
fn rtp_video_pad(encoding: &'static str) -> gst::Pad {
    let caps = gst::Caps::builder("application/x-rtp")
        .field("media", "video")
        .field("encoding-name", encoding)
        .field("clock-rate", 90_000i32)
        .field("payload", 96i32)
        .build();
    gst::Pad::builder(gst::PadDirection::Src)
        .query_function(move |pad, parent, query| match query.view_mut() {
            gst::QueryViewMut::Caps(query) => {
                query.set_result(&caps);
                true
            }
            _ => gst::Pad::query_default(pad, parent, query),
        })
        .build()
}

/// The branch builder is asked before it builds: for a pad carrying a codec this client did not
/// offer it creates no element at all, links nothing, and reports the refusal as such.
#[test]
fn no_element_is_built_for_a_pad_whose_codec_was_not_offered() {
    initialize_gstreamer().expect("GStreamer initializes");
    for codec in OFFERED_CODECS {
        let pipeline = gst::Pipeline::new();
        let source = rtp_video_pad(codec);
        let (fatal_tx, mut fatal_rx) = mpsc::unbounded_channel();
        let error = attach_negotiated_video_branch(
            &pipeline,
            &source,
            offered_all_but(codec),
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
        .map(|_| ())
        .expect_err("a branch for a codec that was not offered");
        let refused = OfferRefused::codec("video", codec);
        assert_eq!(
            error.downcast_ref::<OfferRefused>(),
            Some(&refused),
            "{codec}: {error:#}"
        );
        assert!(
            pipeline.children().is_empty(),
            "{codec}: elements were built: {:?}",
            pipeline
                .children()
                .iter()
                .map(|element| element.name())
                .collect::<Vec<_>>()
        );
        assert!(source.peer().is_none(), "{codec}: the pad was linked");
        assert!(fatal_rx.try_recv().is_err(), "{codec}: the branch reported");
        assert_eq!(
            FatalReason::from_branch_error("video branch failed", &error),
            FatalReason::OfferRefused(refused.to_string()),
            "{codec}"
        );
        // The same pad is admitted by a session that offered its codec.
        assert_eq!(
            offered_video_codec(&source, offered_only(codec))
                .unwrap()
                .label(),
            codec
        );
    }
    assert!(matches!(
        FatalReason::from_branch_error("video branch failed", &anyhow::anyhow!("no decoder")),
        FatalReason::Pipeline(message) if message == "video branch failed: no decoder"
    ));
}

/// The engine reads the text that was checked, and an offer that does not read back as it was
/// written is not answered.
#[test]
fn the_engine_reads_the_text_that_was_checked() {
    skip_without_element!("the_engine_reads_the_text_that_was_checked", "webrtcbin");
    let offer = negotiable_offer(
        "v=0\r\no=- 0 0 IN IP4 192.0.2.1\r\ns=-\r\nt=0 0\r\na=group:BUNDLE 0\r\n\
         m=video 9 UDP/TLS/RTP/SAVPF 96\r\ni=x\r\na=rtpmap:96 H265/90000\r\n\
         a=rtpmap:96 H264/90000\r\na=mid:0\r\na=sendonly\r\na=rtcp-mux\r\n",
    );
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let run = runtime.block_on(play_video_offers(
        offered_only("H264"),
        std::slice::from_ref(&offer),
    ));
    assert!(run.answers.is_empty(), "{:?}", run.answers);
    assert!(run.refusal().is_some(), "{:?}", run.events);
}

/// The capture-time extension is looked for under the id the offer gives it, whichever that is,
/// and under none when a later offer gives it none.
#[test]
fn the_capture_time_extension_is_the_offers_own() {
    skip_without_element!("the_capture_time_extension_is_the_offers_own", "webrtcbin",);
    initialize_gstreamer().expect("GStreamer initializes");
    let offer = negotiable_offer(&video_offer(&["H264"]));
    let line = offer
        .lines()
        .find(|line| line.starts_with("a=extmap:") && line.ends_with(ABS_CAPTURE_TIME_URI))
        .expect("the host stamps its video")
        .to_owned();
    for id in [Some(3), Some(11), None] {
        let given = match id {
            Some(id) => offer.replace(&line, &format!("a=extmap:{id} {ABS_CAPTURE_TIME_URI}")),
            None => offer.replace(&format!("{line}\r\n"), ""),
        };
        let (signal_tx, _signal_rx) = mpsc::unbounded_channel();
        let (fatal_tx, _fatal_rx) = mpsc::unbounded_channel();
        let peer = PeerPipeline::base(
            PeerConnectionId::Video,
            signal_tx,
            fatal_tx,
            Arc::new(SilentObserver),
            None,
            crate::media_candidate::CandidateConfig::default(),
            &SessionTerms {
                advertised_codecs: offered_only("H264"),
                ..SessionTerms::default()
            },
        )
        .unwrap();
        peer.accept_offer(&given, 0).unwrap();
        assert_eq!(
            peer.abs_capture_time_ext_id.load(Ordering::SeqCst),
            id.unwrap_or(ABS_CAPTURE_TIME_EXT_ABSENT),
        );
        peer.pipeline.set_state(gst::State::Null).unwrap();
    }
}

/// Every offer the host is known to send reads back as it was written, once GStreamer has written
/// it: none of them is refused for its form.
#[test]
fn every_known_offer_reads_back_as_written() {
    initialize_gstreamer().expect("GStreamer initializes");
    let read = |text: &str| {
        gst_sdp::SDPMessage::parse_buffer(text.as_bytes())
            .unwrap()
            .as_text()
            .unwrap()
    };
    let mut seen = 0;
    for pin in std::fs::read_dir(repository_root().join("fixtures/quasar-wire")).unwrap() {
        let Ok(files) = std::fs::read_dir(pin.unwrap().path().join("sdp")) else {
            continue;
        };
        for file in files.map(|file| file.unwrap().path()) {
            if file.extension().is_none_or(|kind| kind != "sdp") {
                continue;
            }
            let raw = std::fs::read_to_string(&file).unwrap();
            for text in [raw.clone(), negotiable_offer(&raw)] {
                let written = read(&text);
                assert_eq!(read(&written), written, "{}", file.display());
            }
            seen += 1;
        }
    }
    assert!(seen >= 8, "only {seen} fixtures found");
}

/// Where the filter reads a codec from a mapping, GStreamer reads the same one.
#[test]
fn the_filter_and_gstreamer_read_the_same_codec() {
    initialize_gstreamer().expect("GStreamer initializes");
    let all = AdvertisedCodecs {
        h264: true,
        hevc: true,
        av1: true,
    };
    for (mapping, accepted) in [
        ("96 H264/90000", Some("H264")),
        ("96  H264/90000", Some("H264")),
        ("96 H264/90000 ", Some("H264")),
        ("96   h265/90000/1  ", Some("H265")),
        ("96 AV1/90000", Some("AV1")),
        ("96 H264 /90000", None),
        ("96 H264", None),
        ("096 H264/90000", None),
        ("96\tH264/90000 H265/90000", None),
    ] {
        let offer = format!("v=0\r\nm=video 9 UDP/TLS/RTP/SAVPF 96\r\na=rtpmap:{mapping}\r\n");
        let offer = gst_sdp::SDPMessage::parse_buffer(offer.as_bytes())
            .unwrap()
            .as_text()
            .unwrap();
        let Ok(kept) = crate::advertised_codecs::restrict_offer(&offer, all) else {
            assert_eq!(accepted, None, "{mapping:?} was refused");
            continue;
        };
        let read = gst_sdp::SDPMessage::parse_buffer(kept.sdp.as_bytes())
            .unwrap()
            .media(0)
            .and_then(|media| media.caps_from_media(96))
            .and_then(|caps| caps.structure(0)?.get::<String>("encoding-name").ok())
            .map(|name| name.to_ascii_uppercase());
        assert_eq!(read.as_deref(), accepted, "{mapping:?}");
    }
}

/// A section the host turned off, naming a codec this client did not offer, neither refuses the
/// offer nor puts that codec in the answer.
#[test]
fn an_offer_with_a_disabled_section_is_answered_for_the_live_one() {
    skip_without_element!(
        "an_offer_with_a_disabled_section_is_answered_for_the_live_one",
        "webrtcbin",
    );
    let offer = negotiable_offer(&format!(
        "{}m=video 0 UDP/TLS/RTP/SAVPF 98\r\nc=IN IP4 192.0.2.1\r\na=mid:2\r\na=inactive\r\n\
         a=rtpmap:98 H265/90000\r\n",
        video_offer(&["H264"])
    ));
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let run = runtime.block_on(play_video_offers(
        offered_only("H264"),
        std::slice::from_ref(&offer),
    ));
    assert_eq!(run.refusal(), None, "{:?}", run.events);
    assert_eq!(run.answers.len(), 1, "{:?}", run.ended);
    assert!(run.answers[0].contains("H264/90000"), "{}", run.answers[0]);
    assert!(!run.answers[0].contains("H265"), "{}", run.answers[0]);
}

/// The same for a section that names a codec by its number alone: it is answered as turned off.
#[test]
fn a_disabled_section_with_a_numbered_codec_is_answered_as_disabled() {
    skip_without_element!(
        "a_disabled_section_with_a_numbered_codec_is_answered_as_disabled",
        "webrtcbin",
    );
    let runtime = tokio::runtime::Runtime::new().unwrap();
    for section in [
        "m=audio 0 UDP/TLS/RTP/SAVPF 0",
        "m=video 0 UDP/TLS/RTP/SAVPF 26",
    ] {
        let offer = negotiable_offer(&format!(
            "{}{section}\r\nc=IN IP4 192.0.2.1\r\na=mid:2\r\na=sendonly\r\na=rtcp-mux\r\n",
            video_offer(&["H264"])
        ));
        let run = runtime.block_on(play_video_offers(
            offered_only("H264"),
            std::slice::from_ref(&offer),
        ));
        assert_eq!(run.answers.len(), 1, "{section}: {:?}", run.ended);
        let sections: Vec<_> = run.answers[0]
            .lines()
            .filter(|line| line.starts_with("m="))
            .collect();
        // The live video, the data channel, and the section that is off.
        let ports: Vec<_> = sections
            .iter()
            .filter_map(|line| line.split(' ').nth(1))
            .collect();
        assert_eq!(ports, ["9", "9", "0"], "{section}: {sections:?}");
    }
}

/// Audio is held to Opus and never ends the session: a refused audio offer is reported, the
/// video peer is still answered, and the next audio offer is taken up at once.
#[test]
fn a_refused_audio_offer_leaves_the_session_and_the_next_offer_is_answered() {
    skip_without_element!(
        "a_refused_audio_offer_leaves_the_session_and_the_next_offer_is_answered",
        "webrtcbin",
    );
    let audio = |payload: u32, mapping: &str| {
        let sdp = negotiable_offer(&format!(
            "v=0\r\no=- 0 0 IN IP4 192.0.2.1\r\ns=-\r\nt=0 0\r\na=group:BUNDLE 0\r\n\
             m=audio 9 UDP/TLS/RTP/SAVPF {payload}\r\nc=IN IP4 192.0.2.1\r\na=mid:0\r\n\
             a=sendonly\r\na=rtcp-mux\r\na=rtpmap:{payload} {mapping}\r\n"
        ));
        (PeerConnectionId::Audio, sdp)
    };
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let run = runtime.block_on(play_offers(
        offered_only("H264"),
        &[
            audio(0, "PCMU/8000"),
            audio(111, "OPUS/48000/2"),
            (
                PeerConnectionId::Video,
                negotiable_offer(&video_offer(&["H264"])),
            ),
        ],
    ));
    assert_eq!(failed_audio_offers(&run.events), 1, "{:?}", run.events);
    assert_eq!(run.answers.len(), 2, "the Opus offer and the video offer");
    assert!(run.answers[0].contains("OPUS/48000"), "{}", run.answers[0]);
    assert!(!run.answers[0].contains("PCMU"), "{}", run.answers[0]);
    assert_eq!(video_encodings(&run.answers[1]), ["H264", "RTX"]);
    assert_eq!(run.refusal(), None);
    assert!(run.ended.is_ok(), "{:?}", run.ended);
}

/// The candidate hands the engine the session's own set: an offer naming all three codecs is
/// answered with exactly the one the attach carried, whichever it is.
#[test]
fn the_engine_is_given_the_sessions_codecs() {
    skip_without_element!("the_engine_is_given_the_sessions_codecs", "webrtcbin");
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let offer = negotiable_offer(&video_offer(&OFFERED_CODECS));
    for codec in OFFERED_CODECS {
        let answer = runtime.block_on(async {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let port = listener.local_addr().unwrap().port();
            let mut candidate = candidate_offering(port, offered_only(codec));
            let (stream, _) = tokio::time::timeout(Duration::from_secs(5), listener.accept())
                .await
                .expect("the engine connects")
                .unwrap();
            let mut socket = tokio_tungstenite::accept_async(stream).await.unwrap();
            let frame = SignalingFrame::Offer {
                sdp: offer.clone(),
                pc: Some(PeerConnectionId::Video),
            };
            socket
                .send(Message::Text(serde_json::to_string(&frame).unwrap()))
                .await
                .unwrap();
            let answer = tokio::time::timeout(OFFER_OUTCOME_DEADLINE, async {
                while let Some(Ok(message)) = socket.next().await {
                    let Message::Text(text) = message else {
                        continue;
                    };
                    if let Ok(SignalingFrame::Answer { sdp, .. }) = serde_json::from_str(&text) {
                        return Some(sdp);
                    }
                }
                None
            })
            .await
            .ok()
            .flatten();
            candidate.execute(CandidateCommand::Stop).unwrap();
            answer
        });
        let answer = answer.unwrap_or_else(|| panic!("{codec}: the offer was not answered"));
        assert_eq!(video_encodings(&answer), [codec, "RTX"], "{codec}");
    }
}
