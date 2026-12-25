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

/// Play `offers` as the host's video offers, one after the other, to an engine whose session
/// offered `advertised`. Each offer is settled (answered, or the engine ended) before the next.
async fn play_video_offers(advertised: AdvertisedCodecs, offers: &[String]) -> OfferedRun {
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
    for offer in offers {
        let before = answers.lock().unwrap().len();
        let frame = SignalingFrame::Offer {
            sdp: offer.clone(),
            pc: Some(PeerConnectionId::Video),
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
                if answers.lock().unwrap().len() > before {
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
