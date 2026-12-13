// Included at the end of the engine tests, after the helpers and macros it uses.
//
// P06-012, `signaling.md` amendment 27: the host may send more than one offer for a pc, after
// `restart_ice` or when it replaces a transport. These replay the transcripts in
// `fixtures/transcripts/repeated-offers.json` against the real `run_engine` over a real
// WebSocket. `core/tests/repeated_offers.rs` replays the same transcripts against the fake engine.
//
// The engine runs with an `EngineProbe` attached, which makes the replay deterministic:
// - Every offer the transcript lists as superseded has its set-remote-description callback held
//   until the offer that supersedes it has been admitted, so the supersede path runs every time
//   and does not depend on how fast webrtcbin is.
// - Settling waits until the newest offer's answer has reached the socket and the pc has no
//   exchange in flight and nothing queued. It does not wait on a timer.
// - Each answer that reaches the socket is recorded with its offer epoch, so the test checks
//   which offer was answered, not only how many.
// - The microphone branch is built on `audiotestsrc`, so it always builds and never opens a
//   capture device or triggers a consent prompt.
//
// Run with the engine compiled in, and with skips turned into failures:
//   REQUIRE_GST=1 cargo test -p quasar-client-core --features gstreamer-macos --lib media_gstreamer::

mod offer_transcript {
    include!("../../tests/support/offer_transcript.rs");
}

fn repository_root() -> &'static std::path::Path {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("core sits below the repository root")
}

/// How long one settle may take before the replay gives up on it.
const TRANSCRIPT_SETTLE_DEADLINE: Duration = Duration::from_secs(10);

/// The epoch the engine's driver gives each offer. A fresh engine's driver starts at 0 and bumps
/// once per offer on its pc, and one socket delivers frames in order, so the k-th offer on a pc
/// gets epoch k. The replay checks this against what the probe saw admitted.
fn offer_epochs(
    transcript: &offer_transcript::OfferTranscript,
) -> std::collections::BTreeMap<String, (PeerConnectionId, u64)> {
    let mut counts: std::collections::BTreeMap<PeerConnectionId, u64> =
        std::collections::BTreeMap::new();
    transcript
        .offers()
        .map(|offer| {
            let peer = peer_connection_of(Some(offer.pc.as_str()));
            let epoch = counts.entry(peer).or_default();
            *epoch += 1;
            (offer.id.clone(), (peer, *epoch))
        })
        .collect()
}

/// What the client sent while a transcript played, and what the engine reported.
struct TranscriptReplay {
    frames: Vec<SignalingFrame>,
    events: Vec<CandidateEvent>,
    probe: Arc<EngineProbe>,
}

impl TranscriptReplay {
    fn answers_on(&self, peer: PeerConnectionId) -> Vec<String> {
        self.frames
            .iter()
            .filter_map(|frame| match frame {
                SignalingFrame::Answer {
                    sdp, pc, offer_seq: None, ..
                }
                    if peer_connection_of(pc.map(|pc| pc.as_str())) == peer =>
                {
                    Some(sdp.clone())
                }
                _ => None,
            })
            .collect()
    }
}

/// Play one transcript as the host and record everything the client sends back.
async fn replay_transcript(
    transcripts: &offer_transcript::OfferTranscripts,
    transcript: &offer_transcript::OfferTranscript,
    probe: Arc<EngineProbe>,
) -> TranscriptReplay {
    let epochs = offer_epochs(transcript);
    for id in &transcript.superseded {
        let (peer, epoch) = epochs[id];
        probe.hold_until_superseded(peer, epoch);
    }

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let (command_tx, command_rx) = mpsc::unbounded_channel();
    let (observer, output) = observer_fixture();
    let telemetry = observer.telemetry.clone();
    let engine = tokio::spawn(run_engine(
        RunEngineParams {
            connect_url: format!("ws://127.0.0.1:{port}/v1/signal?token=repeated-offers"),
            observer,
            telemetry: Some(telemetry),
            config: crate::media_candidate::CandidateConfig {
                trust: trust(None, true),
                ..crate::media_candidate::CandidateConfig::default()
            },
            reattach: false,
            ice_servers: Vec::new(),
            probe: Some(probe.clone()),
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
    let frames = Arc::new(Mutex::new(Vec::<SignalingFrame>::new()));
    let recorded = frames.clone();
    let reader = tokio::spawn(async move {
        while let Some(Ok(message)) = host_rx.next().await {
            if let Message::Text(text) = message {
                let frame: SignalingFrame = serde_json::from_str(&text)
                    .unwrap_or_else(|error| panic!("client sent a non-frame {text}: {error}"));
                recorded.lock().unwrap().push(frame);
            }
        }
    });

    // The newest epoch offered on each pc since the last settle.
    let mut unsettled: std::collections::BTreeMap<PeerConnectionId, u64> =
        std::collections::BTreeMap::new();
    for step in &transcript.steps {
        match step {
            offer_transcript::TranscriptStep::Offer(offer) => {
                let (peer, epoch) = epochs[&offer.id];
                unsettled.insert(peer, epoch);
                let frame = SignalingFrame::Offer {
                    sdp: transcripts.offer_sdp(repository_root(), offer),
                    pc: Some(peer),
                    offer_seq: None,
                };
                host_tx
                    .send(Message::Text(serde_json::to_string(&frame).unwrap()))
                    .await
                    .unwrap();
            }
            offer_transcript::TranscriptStep::Settle => {
                // Settled: the newest offer's answer is on the wire, and nothing is in flight or
                // queued behind it. Any answer to an older offer would have reached the socket
                // before that one, so nothing is still to come.
                let settled = tokio::time::timeout(TRANSCRIPT_SETTLE_DEADLINE, async {
                    while !unsettled.iter().all(|(peer, epoch)| {
                        probe.answers_written(*peer).contains(epoch) && probe.idle(*peer)
                    }) {
                        tokio::time::sleep(Duration::from_millis(10)).await;
                    }
                })
                .await;
                assert!(
                    settled.is_ok(),
                    "{}: {unsettled:?} did not settle within {TRANSCRIPT_SETTLE_DEADLINE:?}; \
                     answers written: video {:?}, audio {:?}",
                    transcript.name,
                    probe.answers_written(PeerConnectionId::Video),
                    probe.answers_written(PeerConnectionId::Audio),
                );
                unsettled.clear();
            }
        }
    }

    command_tx.send(Command::Stop).unwrap();
    let ended = tokio::time::timeout(Duration::from_secs(5), engine)
        .await
        .expect("the engine stops when asked")
        .expect("the engine task does not panic");
    assert!(
        ended.is_ok(),
        "{}: the engine must survive every re-offer and end only on Stop: {ended:?}",
        transcript.name
    );
    // The engine has dropped its socket; the reader ends once it has read everything sent.
    let _ = tokio::time::timeout(Duration::from_secs(2), reader).await;
    let frames = frames.lock().unwrap().clone();
    let events = std::mem::take(&mut output.lock().unwrap().events);
    TranscriptReplay {
        frames,
        events,
        probe,
    }
}

/// The mid of the microphone m-line: the audio m-line the host receives on.
fn offered_microphone_mid(offer_sdp: &str) -> Option<String> {
    normalize_sdp(offer_sdp)
        .unwrap()
        .media
        .into_iter()
        .find(|media| {
            media.kind == "audio" && media.direction == Some(crate::wire::Direction::RecvOnly)
        })
        .and_then(|media| media.mid)
}

/// The acceptance test of P06-012 against the GStreamer engine: for every transcript in the
/// fixture, each live offer answered exactly once and in order, no superseded offer answered, the
/// microphone m-line `sendonly` in every audio answer, and each pipeline and the microphone branch
/// built once.
#[test]
fn the_gstreamer_engine_answers_each_live_offer_once_across_re_offers() {
    skip_without_element!(
        "the_gstreamer_engine_answers_each_live_offer_once_across_re_offers",
        "webrtcbin",
        "audiotestsrc",
        "opusenc",
    );
    let transcripts = offer_transcript::OfferTranscripts::load(repository_root());
    assert!(!transcripts.transcripts.is_empty());
    let _serial = super::engine_probe::MICROPHONE_SOURCE_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let runtime = tokio::runtime::Runtime::new().unwrap();
    for transcript in &transcripts.transcripts {
        transcript.assert_well_formed();
        let epochs = offer_epochs(transcript);
        super::engine_probe::MICROPHONE_SOURCE_BUILDS.store(0, Ordering::SeqCst);
        let replay = runtime.block_on(replay_transcript(
            &transcripts,
            transcript,
            EngineProbe::new(true),
        ));
        assert_eq!(
            super::engine_probe::MICROPHONE_SOURCE_BUILDS.load(Ordering::SeqCst),
            1,
            "{}: a successful first attach is not repeated by re-offers",
            transcript.name
        );
        let probe = &replay.probe;

        // The superseded offers were really superseded while their exchange was running: the
        // gate held each one until the newer offer arrived.
        for id in &transcript.superseded {
            assert!(
                probe.held().contains(&epochs[id]),
                "{}: {id} was never held, so its supersede was not exercised",
                transcript.name
            );
        }

        for (pc, peer) in [
            ("video", PeerConnectionId::Video),
            ("audio", PeerConnectionId::Audio),
        ] {
            let offered = transcript.offers().filter(|offer| offer.pc == pc).count() as u64;
            assert_eq!(
                probe.admitted(peer),
                (1..=offered).collect::<Vec<_>>(),
                "{}: every {pc} offer reaches the engine, in order",
                transcript.name
            );

            // Which offer each answer on the wire answers: one per live offer, in order, and none
            // for a superseded offer.
            let answered: Vec<String> = probe
                .answers_written(peer)
                .iter()
                .map(|epoch| {
                    epochs
                        .iter()
                        .find(|(_, (offered_on, offered_epoch))| {
                            *offered_on == peer && offered_epoch == epoch
                        })
                        .map(|(id, _)| id.clone())
                        .unwrap_or_else(|| format!("unknown epoch {epoch}"))
                })
                .collect();
            assert_eq!(
                answered,
                transcript.answered_on(pc),
                "{}: the {pc} pc answers each live offer once, in order, and none it superseded \
                 ({:?})",
                transcript.name,
                transcript.superseded
            );
            assert_eq!(
                replay.answers_on(peer).len(),
                answered.len(),
                "{}: the host received exactly the {pc} answers the engine wrote",
                transcript.name
            );
            assert_eq!(
                probe.builds(peer),
                1,
                "{}: every {pc} offer is applied to the peer connection the engine already has",
                transcript.name
            );
        }

        // The microphone: built once on the test tone, and `sendonly` in every audio answer.
        let microphone_mid = transcript
            .offers()
            .find(|offer| offer.pc == "audio")
            .and_then(|offer| {
                offered_microphone_mid(&transcripts.offer_sdp(repository_root(), offer))
            })
            .expect("the transcripts offer a microphone m-line");
        let microphone_events: Vec<_> = replay
            .events
            .iter()
            .filter_map(|event| match event {
                CandidateEvent::MicrophoneChanged { enabled, error } => Some((*enabled, error)),
                _ => None,
            })
            .collect();
        assert!(
            matches!(microphone_events.as_slice(), [(_, None)]),
            "{}: the microphone branch is built once per session, without error, and never \
             rebuilt by a re-offer: {microphone_events:?}",
            transcript.name
        );
        for answer in replay.answers_on(PeerConnectionId::Audio) {
            let signature = normalize_sdp(&answer).unwrap();
            let microphone = signature
                .media
                .iter()
                .find(|media| media.mid.as_deref() == Some(microphone_mid.as_str()))
                .unwrap_or_else(|| panic!("{}: no microphone m-line in {answer}", transcript.name));
            assert_eq!(
                microphone.direction,
                Some(crate::wire::Direction::SendOnly),
                "{}: every audio answer keeps the microphone m-line sendonly: {answer}",
                transcript.name
            );
        }
    }
}

/// ACC-126: with no capture device the mic m-line is still answered `sendonly` from the first
/// offer, the same on every re-offer; the failed build is tried once and reported once.
#[test]
fn a_missing_capture_device_still_answers_the_microphone_sendonly_on_every_offer() {
    skip_without_element!(
        "a_missing_capture_device_still_answers_the_microphone_sendonly_on_every_offer",
        "webrtcbin",
    );
    let transcripts = offer_transcript::OfferTranscripts::load(repository_root());
    let _serial = super::engine_probe::MICROPHONE_SOURCE_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let runtime = tokio::runtime::Runtime::new().unwrap();
    for transcript in &transcripts.transcripts {
        super::engine_probe::MICROPHONE_SOURCE_BUILDS.store(0, Ordering::SeqCst);
        let replay = runtime.block_on(replay_transcript(
            &transcripts,
            transcript,
            EngineProbe::without_microphone_device(),
        ));
        let microphone_mid = transcript
            .offers()
            .find(|offer| offer.pc == "audio")
            .and_then(|offer| {
                offered_microphone_mid(&transcripts.offer_sdp(repository_root(), offer))
            })
            .expect("the transcripts offer a microphone m-line");
        let answers = replay.answers_on(PeerConnectionId::Audio);
        assert!(answers.len() >= 2, "{}: need a re-offer", transcript.name);
        for answer in answers {
            let signature = normalize_sdp(&answer).unwrap();
            let microphone = signature
                .media
                .iter()
                .find(|media| media.mid.as_deref() == Some(microphone_mid.as_str()))
                .unwrap_or_else(|| panic!("{}: no microphone m-line in {answer}", transcript.name));
            assert_eq!(
                microphone.direction,
                Some(crate::wire::Direction::SendOnly),
                "{}: every audio answer is sendonly with no device: {answer}",
                transcript.name
            );
        }
        assert_eq!(
            super::engine_probe::MICROPHONE_SOURCE_BUILDS.load(Ordering::SeqCst),
            1,
            "{}: the failed attach is not retried on re-offers",
            transcript.name
        );
        // #69: the session starts muted, so a missing device is the microphone unavailable,
        // said once, and never an error nobody asked for.
        let unavailable = replay
            .events
            .iter()
            .filter(|event| matches!(event, CandidateEvent::MicrophoneDeviceRemoved))
            .count();
        assert_eq!(unavailable, 1, "{}: unavailable is said once", transcript.name);
        let errors = replay
            .events
            .iter()
            .filter(|event| {
                matches!(
                    event,
                    CandidateEvent::MicrophoneChanged { error: Some(_), .. }
                )
            })
            .count();
        assert_eq!(errors, 0, "{}: no error at launch", transcript.name);
    }
}
