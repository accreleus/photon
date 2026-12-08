use quasar_client_core::media_candidate::{PeerConnection, SdpRole};
use quasar_client_core::wire::{normalize_sdp, SdpSignature};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FixturePack {
    Current,
    Previous,
    /// The release before `Previous`: no microphone, no `ice_servers`, no `4410`.
    Legacy,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WireSignature {
    H264Basic,
    H264AbrFec,
    H265,
    Av1,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ExpectedSdp {
    pub peer: PeerConnection,
    pub role: SdpRole,
    pub signature: SdpSignature,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdvertisedProfile {
    pub profile_id: String,
    pub wire_signature: WireSignature,
    pub encoder_family: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WireCell {
    pub wire_signature: WireSignature,
    pub encoder_family: String,
    pub profile_aliases: Vec<String>,
}

/// Collapse product-profile aliases while retaining materially different encoder families.
pub fn collapse_wire_cells(profiles: Vec<AdvertisedProfile>) -> Vec<WireCell> {
    let mut cells: BTreeMap<(WireSignature, String), Vec<String>> = BTreeMap::new();
    for profile in profiles {
        cells
            .entry((profile.wire_signature, profile.encoder_family))
            .or_default()
            .push(profile.profile_id);
    }
    cells
        .into_iter()
        .map(|((wire_signature, encoder_family), mut profile_aliases)| {
            profile_aliases.sort();
            WireCell {
                wire_signature,
                encoder_family,
                profile_aliases,
            }
        })
        .collect()
}

pub fn baseline_sdp(
    pack: FixturePack,
    wire: WireSignature,
    microphone: bool,
) -> Result<Vec<ExpectedSdp>, String> {
    let (video_offer, video_answer, audio_offer) = match (pack, wire, microphone) {
        (FixturePack::Previous, WireSignature::H264Basic, true) => (
            include_str!("../../fixtures/quasar-wire/git-ab2f4ac/sdp/video-h264-basic.sdp"),
            Some(include_str!(
                "../../fixtures/quasar-wire/git-ab2f4ac/sdp/video-h264-answer.sdp"
            )),
            include_str!("../../fixtures/quasar-wire/git-ab2f4ac/sdp/audio-mic.sdp"),
        ),
        (FixturePack::Previous, WireSignature::H264Basic, false) => (
            include_str!("../../fixtures/quasar-wire/git-ab2f4ac/sdp/video-h264-basic.sdp"),
            Some(include_str!(
                "../../fixtures/quasar-wire/git-ab2f4ac/sdp/video-h264-answer.sdp"
            )),
            include_str!("../../fixtures/quasar-wire/git-ab2f4ac/sdp/audio-no-mic.sdp"),
        ),
        (FixturePack::Previous, _, _) => {
            return Err(format!(
                "previous fixture pack does not contain the {wire:?} wire signature"
            ))
        }
        (FixturePack::Legacy, WireSignature::H264Basic, _) => (
            include_str!("../../fixtures/quasar-wire/p9-02/sdp/video-h264-basic.sdp"),
            Some(include_str!(
                "../../fixtures/quasar-wire/p9-02/sdp/video-h264-answer.sdp"
            )),
            include_str!("../../fixtures/quasar-wire/p9-02/sdp/audio-no-mic.sdp"),
        ),
        (FixturePack::Legacy, _, _) => {
            return Err(format!(
                "legacy fixture pack does not contain the {wire:?} wire signature"
            ))
        }
        (FixturePack::Current, WireSignature::H264Basic, true) => (
            include_str!("../../fixtures/quasar-wire/git-0914984/sdp/video-h264-basic.sdp"),
            Some(include_str!(
                "../../fixtures/quasar-wire/git-0914984/sdp/video-h264-answer.sdp"
            )),
            include_str!("../../fixtures/quasar-wire/git-0914984/sdp/audio-mic.sdp"),
        ),
        (FixturePack::Current, WireSignature::H264Basic, false) => (
            include_str!("../../fixtures/quasar-wire/git-0914984/sdp/video-h264-basic.sdp"),
            Some(include_str!(
                "../../fixtures/quasar-wire/git-0914984/sdp/video-h264-answer.sdp"
            )),
            include_str!("../../fixtures/quasar-wire/git-0914984/sdp/audio-no-mic.sdp"),
        ),
        (FixturePack::Current, WireSignature::H264AbrFec, microphone) => (
            include_str!("../../fixtures/quasar-wire/git-0914984/sdp/video-h264-abr-fec.sdp"),
            None,
            if microphone {
                include_str!("../../fixtures/quasar-wire/git-0914984/sdp/audio-mic.sdp")
            } else {
                include_str!("../../fixtures/quasar-wire/git-0914984/sdp/audio-no-mic.sdp")
            },
        ),
        (FixturePack::Current, WireSignature::H265, microphone) => (
            include_str!("../../fixtures/quasar-wire/git-0914984/sdp/video-h265.sdp"),
            None,
            if microphone {
                include_str!("../../fixtures/quasar-wire/git-0914984/sdp/audio-mic.sdp")
            } else {
                include_str!("../../fixtures/quasar-wire/git-0914984/sdp/audio-no-mic.sdp")
            },
        ),
        (FixturePack::Current, WireSignature::Av1, microphone) => (
            include_str!("../../fixtures/quasar-wire/git-0914984/sdp/video-av1.sdp"),
            None,
            if microphone {
                include_str!("../../fixtures/quasar-wire/git-0914984/sdp/audio-mic.sdp")
            } else {
                include_str!("../../fixtures/quasar-wire/git-0914984/sdp/audio-no-mic.sdp")
            },
        ),
    };
    let mut expected = vec![
        ExpectedSdp {
            peer: PeerConnection::Video,
            role: SdpRole::HostOffer,
            signature: normalize_sdp(video_offer).expect("canonical video offer fixture"),
        },
        ExpectedSdp {
            peer: PeerConnection::Audio,
            role: SdpRole::HostOffer,
            signature: normalize_sdp(audio_offer).expect("canonical audio offer fixture"),
        },
    ];
    if let Some(video_answer) = video_answer {
        expected.push(ExpectedSdp {
            peer: PeerConnection::Video,
            role: SdpRole::ClientAnswer,
            signature: normalize_sdp(video_answer).expect("canonical video answer fixture"),
        });
    }
    Ok(expected)
}

pub fn canonical_ping(pack: FixturePack) -> Vec<u8> {
    let raw = match pack {
        FixturePack::Current => {
            include_str!("../../fixtures/quasar-wire/git-0914984/input.json")
        }
        FixturePack::Previous => {
            include_str!("../../fixtures/quasar-wire/git-ab2f4ac/input.json")
        }
        FixturePack::Legacy => include_str!("../../fixtures/quasar-wire/p9-02/input.json"),
    };
    let fixture: serde_json::Value = serde_json::from_str(raw).expect("canonical input fixture");
    let ping = fixture["messages"]
        .as_array()
        .and_then(|messages| messages.iter().find(|message| message["t"] == "ping"))
        .expect("fixture ping message");
    serde_json::to_vec(ping).expect("serialize canonical ping")
}

pub fn takeover_close_code(pack: FixturePack) -> Option<u16> {
    match pack {
        FixturePack::Current | FixturePack::Previous => Some(4410),
        FixturePack::Legacy => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_compatible_fixture_pack_feeds_the_live_harness() {
        for pack in [
            FixturePack::Current,
            FixturePack::Previous,
            FixturePack::Legacy,
        ] {
            assert_eq!(
                baseline_sdp(pack, WireSignature::H264Basic, false)
                    .unwrap()
                    .len(),
                3
            );
            let ping: serde_json::Value = serde_json::from_slice(&canonical_ping(pack)).unwrap();
            assert_eq!(ping["t"], "ping");
            assert!(ping.get("id").is_some());
            assert!(ping.get("tc").is_some());
        }
    }

    #[test]
    fn every_current_distinct_video_signature_is_loadable() {
        for wire in [
            WireSignature::H264Basic,
            WireSignature::H264AbrFec,
            WireSignature::H265,
            WireSignature::Av1,
        ] {
            assert!(baseline_sdp(FixturePack::Current, wire, false)
                .unwrap()
                .iter()
                .any(|expected| expected.peer == PeerConnection::Video));
        }
    }

    #[test]
    fn unsupported_previous_wire_signature_is_a_normal_error() {
        for pack in [FixturePack::Previous, FixturePack::Legacy] {
            assert!(baseline_sdp(pack, WireSignature::Av1, false).is_err());
        }
    }

    #[test]
    fn aliases_collapse_but_encoder_families_remain_distinct() {
        let cells = collapse_wire_cells(vec![
            AdvertisedProfile {
                profile_id: "1080p60".into(),
                wire_signature: WireSignature::H264Basic,
                encoder_family: "amd-vulkan".into(),
            },
            AdvertisedProfile {
                profile_id: "720p60".into(),
                wire_signature: WireSignature::H264Basic,
                encoder_family: "amd-vulkan".into(),
            },
            AdvertisedProfile {
                profile_id: "1080p60".into(),
                wire_signature: WireSignature::H264Basic,
                encoder_family: "nvidia-vulkan".into(),
            },
        ]);
        assert_eq!(cells.len(), 2);
        assert_eq!(cells[0].profile_aliases.len(), 2);
        assert_eq!(cells[1].profile_aliases.len(), 1);
    }
}
