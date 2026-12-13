//! P06-012, `signaling.md` amendment 27: the host may send more than one offer for a pc, after
//! `restart_ice` or when it replaces a transport (a takeover, or a client that rebuilt its peer
//! connections). The client applies each to the peer connection it already has, one at a time; an
//! offer that arrives while the previous answer is still being produced supersedes it, and the
//! superseded answer is never sent. The microphone m-line is answered `sendonly` every time.
//!
//! This replays `fixtures/transcripts/repeated-offers.json` through the real [`SignalingDriver`]
//! with a deterministic fake engine standing in for `webrtcbin`. The GStreamer engine replays the
//! same transcripts over a real WebSocket in `media_gstreamer::tests` (feature
//! `gstreamer-macos` or `gstreamer-linux`).
//!
//! **What this test does and does not prove.** The part under test is the real
//! [`SignalingDriver`]: that it accepts every repeat offer, hands out a new epoch for each, and
//! keeps a superseded answer off the wire (the "answers every offer" run removes the fake's own
//! fence, so only the driver stands in the way). Everything else here is the fake checking its
//! own model: its offer queue mirrors the engine's `admit_offer`/`take_deferred_offer` but is not
//! that code, and its microphone, rebuild and fence counters count what the fake itself does.
//! The microphone staying `sendonly` and the engine not rebuilding are verified only by the
//! GStreamer test, against real `webrtcbin`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use quasar_client_core::{
    signaling::{LocalEvent, PeerConnectionId, SignalingAction, SignalingDriver},
    wire::{normalize_sdp, Direction, SdpSignature, SignalingFrame},
};

#[path = "support/offer_transcript.rs"]
#[allow(dead_code)]
mod offer_transcript;

use offer_transcript::{OfferTranscript, OfferTranscripts, TranscriptStep};

fn repository_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("core sits below the repository root")
        .to_owned()
}

fn peer_of(pc: &str) -> PeerConnectionId {
    match pc {
        "video" => PeerConnectionId::Video,
        "audio" => PeerConnectionId::Audio,
        other => panic!("unknown pc {other:?} in the transcript"),
    }
}

/// One m-line's transceiver, as the first offer created it.
#[derive(Debug, Clone, PartialEq)]
struct FakeTransceiver {
    mid: String,
    kind: String,
    /// Our side's direction; `None` for the data channel's m-line.
    direction: Option<Direction>,
}

/// One peer connection of a deterministic stand-in for the GStreamer engine.
///
/// It keeps the engine's contract rather than its machinery. One exchange runs at a time; an offer
/// that arrives meanwhile is queued, a newer one replacing it (latest-wins). When the remote
/// description has been applied, an exchange whose offer the driver has since superseded stops
/// there and asks for no answer. The first offer builds the pipeline and its transceivers, and the
/// microphone's send branch, which marks that transceiver `sendonly`, is built once. A later offer
/// is applied to those transceivers; one that would need a different set counts as a rebuild.
///
/// `fenced: false` drops the engine's own epoch check and creates an answer for every offer it
/// applies, as a browser does. Then nothing but the driver stands between a superseded answer and
/// the wire, so the same transcript checks the driver's half of the rule on its own.
struct FakePeer {
    driver: SignalingDriver,
    fenced: bool,
    transceivers: Vec<FakeTransceiver>,
    pipeline_builds: u32,
    microphone_builds: u32,
    in_flight: Option<(String, u64)>,
    queued: Option<(String, u64)>,
    /// Which transcript offer each epoch the driver handed out belongs to.
    offer_of_epoch: BTreeMap<u64, String>,
    /// Every answer that reached the wire: the offer it answers, and its SDP.
    sent: Vec<(String, String)>,
}

impl FakePeer {
    fn new(pc: PeerConnectionId, fenced: bool) -> Self {
        Self {
            driver: SignalingDriver::for_pc(pc),
            fenced,
            transceivers: Vec::new(),
            pipeline_builds: 0,
            microphone_builds: 0,
            in_flight: None,
            queued: None,
            offer_of_epoch: BTreeMap::new(),
            sent: Vec::new(),
        }
    }

    /// The host's offer arrives on the socket.
    fn receive_offer(&mut self, id: &str, sdp: String) {
        let pc = self.driver.pc();
        let actions = self.driver.on_frame(SignalingFrame::Offer {
            sdp: sdp.clone(),
            pc: Some(pc),
            offer_seq: None,
        });
        let epoch = match actions.as_slice() {
            [SignalingAction::SetRemoteDescription { sdp: applied }, SignalingAction::CreateAnswer { epoch }]
                if *applied == sdp =>
            {
                *epoch
            }
            other => panic!("{id}: a repeat offer must be applied, not refused: {other:?}"),
        };
        self.offer_of_epoch.insert(epoch, id.to_string());
        if self.in_flight.is_none() {
            self.in_flight = Some((sdp, epoch));
        } else {
            self.queued = Some((sdp, epoch));
        }
    }

    /// Let every exchange this peer connection has started run to completion.
    fn settle(&mut self) {
        while let Some((sdp, epoch)) = self.in_flight.take() {
            self.exchange(&sdp, epoch);
            self.in_flight = self.queued.take();
        }
    }

    fn exchange(&mut self, sdp: &str, epoch: u64) {
        let offer = normalize_sdp(sdp).expect("transcript offers parse");
        self.set_remote_description(&offer);
        if self.fenced && self.driver.offer_epoch() != epoch {
            // Superseded while its remote description was being applied: the GStreamer engine's
            // epoch fence stops here and never calls `create-answer`.
            return;
        }
        let answer = self.create_answer(&offer);
        for action in self
            .driver
            .on_local_event(LocalEvent::AnswerCreated { sdp: answer, epoch })
        {
            if let SignalingAction::SendAnswer { sdp, pc } = action {
                assert_eq!(pc, self.driver.pc());
                self.sent.push((self.offer_of_epoch[&epoch].clone(), sdp));
            }
        }
    }

    fn set_remote_description(&mut self, offer: &SdpSignature) {
        let offered: Vec<FakeTransceiver> = offer
            .media
            .iter()
            .map(|media| FakeTransceiver {
                mid: media.mid.clone().expect("every offered m-line has a mid"),
                kind: media.kind.clone(),
                direction: match media.direction {
                    Some(Direction::SendOnly) => Some(Direction::RecvOnly),
                    // Until something is attached to send on it, a host-`recvonly` m-line has
                    // nothing to answer with.
                    Some(_) => Some(Direction::Inactive),
                    None => None,
                },
            })
            .collect();
        let same_shape = self.transceivers.len() == offered.len()
            && self
                .transceivers
                .iter()
                .zip(&offered)
                .all(|(have, new)| have.mid == new.mid && have.kind == new.kind);
        if !same_shape {
            self.pipeline_builds += 1;
            self.transceivers = offered;
        }
        // The microphone: the audio m-line the host receives on. Its send branch is built once and
        // the transceiver stays `sendonly` from then on.
        for (media, transceiver) in offer.media.iter().zip(self.transceivers.iter_mut()) {
            let microphone = media.kind == "audio" && media.direction == Some(Direction::RecvOnly);
            if microphone && transceiver.direction != Some(Direction::SendOnly) {
                self.microphone_builds += 1;
                transceiver.direction = Some(Direction::SendOnly);
            }
        }
    }

    fn create_answer(&self, offer: &SdpSignature) -> String {
        let mut lines = vec![
            "v=0".to_string(),
            "o=- 1 1 IN IP4 0.0.0.0".into(),
            "s=-".into(),
            "t=0 0".into(),
            format!("a=group:BUNDLE {}", offer.bundle.join(" ")),
        ];
        for (media, transceiver) in offer.media.iter().zip(&self.transceivers) {
            lines.push(format!(
                "m={} 9 {} {}",
                media.kind,
                media.protocol,
                media.formats.join(" ")
            ));
            lines.push("c=IN IP4 0.0.0.0".into());
            lines.push(format!("a=mid:{}", transceiver.mid));
            if let Some(direction) = transceiver.direction {
                lines.push(format!(
                    "a={}",
                    serde_json::to_value(direction).unwrap().as_str().unwrap()
                ));
            }
            for (payload, codec) in &media.codecs {
                let channels = codec
                    .channels
                    .map(|channels| format!("/{channels}"))
                    .unwrap_or_default();
                lines.push(format!(
                    "a=rtpmap:{payload} {}/{}{channels}",
                    codec.name, codec.clock_rate
                ));
            }
        }
        format!("{}\r\n", lines.join("\r\n"))
    }
}

/// A fake engine: one [`FakePeer`] per pc, fed the transcript.
struct FakeEngine {
    video: FakePeer,
    audio: FakePeer,
}

impl FakeEngine {
    fn replay(transcripts: &OfferTranscripts, transcript: &OfferTranscript, fenced: bool) -> Self {
        let mut engine = Self {
            video: FakePeer::new(PeerConnectionId::Video, fenced),
            audio: FakePeer::new(PeerConnectionId::Audio, fenced),
        };
        let root = repository_root();
        for step in &transcript.steps {
            match step {
                TranscriptStep::Offer(offer) => {
                    let sdp = transcripts.offer_sdp(&root, offer);
                    engine
                        .peer(peer_of(&offer.pc))
                        .receive_offer(&offer.id, sdp);
                }
                TranscriptStep::Settle => {
                    engine.video.settle();
                    engine.audio.settle();
                }
            }
        }
        engine
    }

    fn peer(&mut self, pc: PeerConnectionId) -> &mut FakePeer {
        match pc {
            PeerConnectionId::Video => &mut self.video,
            PeerConnectionId::Audio => &mut self.audio,
        }
    }
}

fn microphone_mid(transcripts: &OfferTranscripts, transcript: &OfferTranscript) -> String {
    let offer = transcript
        .offers()
        .find(|offer| offer.pc == "audio")
        .expect("the transcripts offer audio");
    normalize_sdp(&transcripts.offer_sdp(&repository_root(), offer))
        .unwrap()
        .media
        .into_iter()
        .find(|media| media.kind == "audio" && media.direction == Some(Direction::RecvOnly))
        .and_then(|media| media.mid)
        .expect("the transcripts offer a microphone m-line")
}

/// The acceptance test of P06-012 against the fake engine.
#[test]
fn the_fake_engine_answers_each_live_offer_once_across_re_offers() {
    let transcripts = OfferTranscripts::load(&repository_root());
    assert!(!transcripts.transcripts.is_empty());
    for (transcript, fenced) in transcripts
        .transcripts
        .iter()
        .flat_map(|transcript| [(transcript, true), (transcript, false)])
    {
        transcript.assert_well_formed();
        let label = format!(
            "{} ({})",
            transcript.name,
            if fenced {
                "fenced engine"
            } else {
                "engine that answers every offer"
            }
        );
        let mut engine = FakeEngine::replay(&transcripts, transcript, fenced);

        for pc in ["video", "audio"] {
            let peer = engine.peer(peer_of(pc));
            let answered: Vec<String> = peer.sent.iter().map(|(id, _)| id.clone()).collect();
            assert_eq!(
                answered,
                transcript.answered_on(pc),
                "{}: the {pc} pc answers each live offer once, in order",
                label
            );
            for superseded in &transcript.superseded {
                assert!(
                    !answered.contains(superseded),
                    "{}: {superseded} was superseded and must not be answered",
                    label
                );
            }
            assert_eq!(
                peer.pipeline_builds, 1,
                "{}: every offer on {pc} is applied to the peer connection it already has",
                label
            );
            assert!(
                !peer.driver.offer_outstanding(),
                "{}: nothing is left unanswered on {pc} once the transcript settles",
                label
            );
        }

        let microphone_mid = microphone_mid(&transcripts, transcript);
        let audio = engine.peer(PeerConnectionId::Audio);
        assert_eq!(
            audio.microphone_builds, 1,
            "{}: the microphone branch is built once and never rebuilt by a re-offer",
            label
        );
        for (id, answer) in &audio.sent {
            let microphone = normalize_sdp(answer)
                .unwrap()
                .media
                .into_iter()
                .find(|media| media.mid.as_deref() == Some(microphone_mid.as_str()))
                .unwrap_or_else(|| panic!("{}: {id}'s answer has no microphone m-line", label));
            assert_eq!(
                microphone.direction,
                Some(Direction::SendOnly),
                "{}: the answer to {id} keeps the microphone m-line sendonly",
                label
            );
        }
    }
}

/// The fixture must say something: at least one pc gets two live offers, and at least one offer
/// is superseded. A transcript file edited down to a single offer would pass every check above.
#[test]
fn the_transcripts_cover_repeat_and_superseded_offers() {
    let transcripts = OfferTranscripts::load(&repository_root());
    for pc in ["video", "audio"] {
        assert!(
            transcripts
                .transcripts
                .iter()
                .any(|transcript| transcript.answered_on(pc).len() >= 2),
            "no transcript answers two offers on {pc}"
        );
        assert!(
            transcripts.transcripts.iter().any(|transcript| transcript
                .offers()
                .any(|offer| offer.pc == pc && transcript.superseded.contains(&offer.id))),
            "no transcript supersedes an offer on {pc}"
        );
    }
    // Amendment 27's two kinds of repeat offer: the same transport one version on (restart_ice),
    // and a replaced transport starting again at version 0.
    let offers: Vec<_> = transcripts
        .transcripts
        .iter()
        .flat_map(|transcript| transcript.offers())
        .collect();
    assert!(offers
        .iter()
        .any(|offer| offer.transport == 1 && offer.version > 0));
    assert!(offers
        .iter()
        .any(|offer| offer.transport > 1 && offer.version == 0));
}

/// The offers built from one fixture differ exactly where amendment 27 says a replaced transport
/// differs: the `o=` line and the ICE credentials. Everything the media signature covers is equal.
#[test]
fn a_replaced_transport_changes_only_its_session_and_credentials() {
    let fixture = std::fs::read_to_string(
        repository_root().join("fixtures/quasar-wire/git-0914984/sdp/audio-mic.sdp"),
    )
    .unwrap();
    let first = offer_transcript::transcript_offer_sdp(&fixture, 1, 0);
    let restart = offer_transcript::transcript_offer_sdp(&fixture, 1, 1);
    let replaced = offer_transcript::transcript_offer_sdp(&fixture, 2, 0);

    assert_eq!(normalize_sdp(&first), normalize_sdp(&replaced));
    assert_eq!(normalize_sdp(&first), normalize_sdp(&restart));
    let line = |sdp: &str, prefix: &str| {
        sdp.lines()
            .find(|line| line.starts_with(prefix))
            .unwrap()
            .to_string()
    };
    assert_ne!(line(&first, "o="), line(&replaced, "o="));
    assert_ne!(
        line(&first, "a=ice-ufrag:"),
        line(&replaced, "a=ice-ufrag:")
    );
    assert_eq!(line(&first, "a=ice-ufrag:"), line(&restart, "a=ice-ufrag:"));
    assert_eq!(
        line(&first, "a=fingerprint:"),
        line(&replaced, "a=fingerprint:")
    );
}
