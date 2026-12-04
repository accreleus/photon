// The repeated-offer transcripts (P06-012, `signaling.md` amendment 27), shared by both engines
// that replay them: `core/tests/repeated_offers.rs` drives the fake engine through the real
// `SignalingDriver`, and `core/src/media_gstreamer/repeated_offer_tests.rs` drives the real
// GStreamer engine over a real WebSocket. One loader and one SDP builder, so the two cannot
// disagree about what the fixture says.
//
// Pulled in with `#[path]` from the integration test and with `include!` from the library's test
// module. It therefore names nothing from the crate and uses plain `//` comments: an inner doc
// comment is not allowed in an `include!`d file.

/// The whole `repeated-offers.json` fixture.
#[derive(Debug, serde::Deserialize)]
pub struct OfferTranscripts {
    /// The wire pack, below `fixtures/`, that `sdp_fixture` paths are relative to.
    pub pack: String,
    pub transcripts: Vec<OfferTranscript>,
}

/// One host-side script, and the offers the client must and must not answer.
#[derive(Debug, serde::Deserialize)]
pub struct OfferTranscript {
    pub name: String,
    pub steps: Vec<TranscriptStep>,
    /// Every offer the client answers, exactly once each.
    pub answered: Vec<String>,
    /// Offers a newer offer for the same pc replaced before they were answered.
    pub superseded: Vec<String>,
}

#[derive(Debug, Clone, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TranscriptStep {
    /// The host sends this offer.
    Offer(TranscriptOffer),
    /// The client finishes every exchange it has started before the next step.
    Settle,
}

#[derive(Debug, Clone, serde::Deserialize)]
pub struct TranscriptOffer {
    pub id: String,
    /// `"video"` or `"audio"`, as on the wire.
    pub pc: String,
    /// Relative to the fixture pack.
    pub sdp_fixture: String,
    /// Which host transport sent it. A new transport is a new SDP session with new ICE
    /// credentials; the same transport re-offering is the same session one version on.
    pub transport: u32,
    /// The `o=` session version.
    pub version: u32,
}

impl OfferTranscripts {
    /// Load `fixtures/transcripts/repeated-offers.json` from the checkout at `repository_root`.
    pub fn load(repository_root: &std::path::Path) -> Self {
        let path = repository_root.join("fixtures/transcripts/repeated-offers.json");
        let json = std::fs::read_to_string(&path)
            .unwrap_or_else(|error| panic!("read {}: {error}", path.display()));
        serde_json::from_str(&json).expect("repeated-offers.json must parse")
    }

    /// The SDP the host sends for `offer`, session line and credentials included.
    pub fn offer_sdp(&self, repository_root: &std::path::Path, offer: &TranscriptOffer) -> String {
        let path = repository_root
            .join("fixtures")
            .join(&self.pack)
            .join(&offer.sdp_fixture);
        let fixture = std::fs::read_to_string(&path)
            .unwrap_or_else(|error| panic!("read {}: {error}", path.display()));
        transcript_offer_sdp(&fixture, offer.transport, offer.version)
    }
}

impl OfferTranscript {
    /// Every offer the transcript sends, in order.
    pub fn offers(&self) -> impl Iterator<Item = &TranscriptOffer> {
        self.steps.iter().filter_map(|step| match step {
            TranscriptStep::Offer(offer) => Some(offer),
            TranscriptStep::Settle => None,
        })
    }

    /// The offers on `pc` the client must answer, in the order it must answer them.
    pub fn answered_on(&self, pc: &str) -> Vec<String> {
        self.offers()
            .filter(|offer| offer.pc == pc && self.answered.contains(&offer.id))
            .map(|offer| offer.id.clone())
            .collect()
    }

    /// The fixture's own consistency: every offer is either answered or superseded, never both,
    /// and nothing is listed that the transcript does not send.
    pub fn assert_well_formed(&self) {
        let ids: Vec<&String> = self.offers().map(|offer| &offer.id).collect();
        for id in self.answered.iter().chain(&self.superseded) {
            assert!(
                ids.contains(&id),
                "{}: {id} is listed but never offered",
                self.name
            );
        }
        for id in &ids {
            let answered = self.answered.contains(id);
            let superseded = self.superseded.contains(id);
            assert!(
                answered != superseded,
                "{}: {id} must be exactly one of answered or superseded",
                self.name
            );
        }
        assert!(
            matches!(self.steps.last(), Some(TranscriptStep::Settle)),
            "{}: a transcript must end settled, or its last answers are not observable",
            self.name
        );
    }
}

/// Build the offer a host transport would send from a hand-authored SDP fixture.
///
/// The fixtures describe Quasar's media semantics and deliberately carry no per-session
/// credentials. Amendment 27 says what changes between transports: the `o=` session id and the
/// ICE credentials. What does not: the DTLS fingerprint, `a=setup:actpass`, the mids and the
/// m-line order. These values are synthetic and appear nowhere outside this test.
pub fn transcript_offer_sdp(fixture: &str, transport: u32, version: u32) -> String {
    let mut lines = Vec::new();
    for line in fixture.lines() {
        if line.starts_with("o=") {
            lines.push(format!(
                "o=- {} {version} IN IP4 192.0.2.1",
                4_000_000_000_u64 + u64::from(transport)
            ));
            continue;
        }
        lines.push(line.to_string());
        if line.starts_with("a=mid:") {
            lines.push(format!("a=ice-ufrag:tr{transport}u"));
            lines.push(format!("a=ice-pwd:transport{transport}syntheticpassword"));
            lines.push("a=setup:actpass".into());
            lines.push(
                "a=fingerprint:sha-256 \
                 14:B7:E6:80:0F:8B:9F:14:3A:AF:9C:1C:F9:F1:A2:F1:\
                 6E:1E:AF:74:99:0D:8A:6A:0A:1E:AA:0E:AA:0E:AA:0E"
                    .into(),
            );
        }
    }
    format!("{}\r\n", lines.join("\r\n"))
}
