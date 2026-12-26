//! The video codecs this client offered to decode for a session, and the rule every media path
//! applies with them: nothing is negotiated, parsed or decoded for a codec outside that set.
//!
//! The set is what the capability report claimed for this device, build and settings
//! ([`crate::capability::Capabilities::codecs`]). Policy stamps it on each
//! [`crate::player::MediaSession`]; the engine carries it to the peer connections and the
//! WebTransport pump. Three places ask it:
//!
//! - [`restrict_offer`], before a host offer (the first, or any later one) reaches the peer
//!   connection: payload types for other codecs are taken out, so the answer names only codecs
//!   from the set, and an offer left with none is refused.
//! - the video branch, before it builds a depayloader, parser or decoder for a pad.
//! - the WebTransport pump, before it builds a parser for the codec a stream declares.
//!
//! Pure text and no engine types, so it builds and is tested on every target.

use std::borrow::Cow;

use crate::capability::CodecMap;

/// The video codecs this client offered to decode for one session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AdvertisedCodecs {
    pub h264: bool,
    pub hevc: bool,
    pub av1: bool,
}

impl AdvertisedCodecs {
    /// Nothing offered (a build with no decoder).
    pub const fn none() -> Self {
        Self {
            h264: false,
            hevc: false,
            av1: false,
        }
    }

    /// H.264 alone: the protocol's floor, which the server resolves a launch to whatever a
    /// device reported. What a session is held to when this run has reported nothing.
    pub const fn protocol_floor() -> Self {
        Self {
            h264: true,
            hevc: false,
            av1: false,
        }
    }

    /// The set a capability report claimed. With no report this run, the protocol floor.
    pub fn from_report(reported: Option<CodecMap>) -> Self {
        match reported {
            Some(codecs) => Self {
                h264: codecs.h264,
                hevc: codecs.hevc,
                av1: codecs.av1,
            },
            None => Self::protocol_floor(),
        }
    }

    /// The set as the WebTransport claim carries it (`webcodecs`): the same H.264 and HEVC, and
    /// never AV1, which that path does not offer
    /// ([`crate::capability::Capabilities::with_webtransport`]).
    pub fn for_webtransport(self) -> Self {
        Self { av1: false, ..self }
    }

    /// Whether `name` (an SDP encoding name or a stream's declared codec, any case) is in the set.
    pub fn allows(&self, name: &str) -> bool {
        match name.to_ascii_uppercase().as_str() {
            "H264" => self.h264,
            "H265" | "HEVC" => self.hevc,
            "AV1" => self.av1,
            _ => false,
        }
    }
}

impl Default for AdvertisedCodecs {
    /// The protocol floor: a caller with no report is held to H.264.
    fn default() -> Self {
        Self::protocol_floor()
    }
}

/// A host offer, or a stream's declared codec, that names nothing this client offered to decode.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OfferRefused {
    /// `video` or `audio`.
    pub media: &'static str,
    /// The codecs it did name. Empty when it could not be read.
    pub offered: Vec<String>,
}

impl OfferRefused {
    /// The refusal of an offer that does not read back as it was written.
    pub fn unreadable(media: &'static str) -> Self {
        Self {
            media,
            offered: Vec::new(),
        }
    }

    /// The refusal of a single declared `codec` (a WebTransport stream's, a pad's).
    pub fn codec(media: &'static str, codec: &str) -> Self {
        Self {
            media,
            offered: vec![codec.to_owned()],
        }
    }
}

impl std::fmt::Display for OfferRefused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.offered.is_empty() {
            return write!(f, "the host offered {} {UNREADABLE}", self.media);
        }
        write!(
            f,
            "the host offered {} as {}, which this device did not offer to play",
            self.media,
            self.offered.join(", ")
        )
    }
}

impl std::error::Error for OfferRefused {}

/// A host offer cut down to what this client offered to decode.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RestrictedOffer<'a> {
    /// The offer to apply: the original when nothing was taken out.
    pub sdp: Cow<'a, str>,
    /// The codecs taken out, as `media/NAME`, in offer order and without repeats.
    pub withheld: Vec<String>,
}

/// Formats that carry or protect another format's packets and select no decoder of their own.
/// Retransmission is kept only with the format it repeats (`Section::keeps`).
pub(crate) fn is_protection(encoding: &str) -> bool {
    matches!(encoding, "RED" | "ULPFEC" | "FLEXFEC-03")
}

/// Whether `encoding` is a codec this client offered for `media`. Audio is Opus and nothing else
/// (the report's `audio.codecs`).
fn offered_for(media: &str, encoding: &str, advertised: AdvertisedCodecs) -> bool {
    match media {
        "video" => advertised.allows(encoding),
        _ => encoding == "OPUS",
    }
}

/// The payload type an `a=rtpmap:`, `a=fmtp:` or `a=rtcp-fb:` line is about, and the rest of it.
fn payload_attribute<'a>(line: &'a str, name: &str) -> Option<(&'a str, &'a str)> {
    let rest = line
        .strip_prefix("a=")?
        .strip_prefix(name)?
        .strip_prefix(':')?;
    Some(rest.split_once(' ').unwrap_or((rest, "")))
}

/// Whether `payload` is written the one way a payload type is: plain decimal, 0 to 127. Any other
/// spelling could be read as a different number by a different parser.
fn is_payload_type(payload: &str) -> bool {
    payload
        .parse::<u8>()
        .is_ok_and(|number| number <= 127 && number.to_string() == payload)
}

/// The encoding an `a=rtpmap:` value names, upper-cased, when it is written as
/// `<encoding>/<clock rate>[/<channels>]` and nothing else but spaces around it.
fn mapped_encoding(value: &str) -> Option<String> {
    let mut parts = value.trim_matches(' ').split('/');
    let (encoding, clock) = (parts.next()?, parts.next()?);
    let number = |text: &str| !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit());
    let named = !encoding.is_empty()
        && encoding
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'+'));
    let channels = parts.next().is_none_or(number);
    (named && number(clock) && channels && parts.next().is_none())
        .then(|| encoding.to_ascii_uppercase())
}

/// One `m=` section of an offer, as the restriction reads it.
struct Section<'a> {
    /// The rule it is held to: `audio`, or `video` for every other section on an RTP transport.
    media: &'static str,
    /// The kind, port and transport, kept as written.
    kind: &'a str,
    port: &'a str,
    proto: &'a str,
    formats: Vec<&'a str>,
    /// Payload type to upper-cased encoding name, from the first `a=rtpmap:` that names it.
    encodings: Vec<(&'a str, String)>,
    /// Payload type to the payload type it retransmits, from `a=fmtp:… apt=`.
    retransmits: Vec<(&'a str, &'a str)>,
    /// Turned off by the host (port 0, and not merely bundled with another section).
    disabled: bool,
}

impl<'a> Section<'a> {
    /// The section, when it carries media: a video or an audio one, or any on an RTP transport.
    fn parse(lines: &[&'a str]) -> Option<Self> {
        let mut fields = lines.first()?.strip_prefix("m=")?.split_whitespace();
        let (kind, port, proto) = (fields.next()?, fields.next()?, fields.next()?);
        let media = if kind.eq_ignore_ascii_case("audio") {
            "audio"
        } else if kind.eq_ignore_ascii_case("video") || proto.to_ascii_uppercase().contains("RTP") {
            "video"
        } else {
            return None;
        };
        let mut section = Section {
            media,
            disabled: port == "0" && !lines.contains(&"a=bundle-only"),
            kind,
            port,
            proto,
            formats: fields.collect(),
            encodings: Vec::new(),
            retransmits: Vec::new(),
        };
        for line in &lines[1..] {
            if let Some((payload, value)) = payload_attribute(line, "rtpmap") {
                if section.encoding(payload).is_none() && is_payload_type(payload) {
                    if let Some(encoding) = mapped_encoding(value) {
                        section.encodings.push((payload, encoding));
                    }
                }
            } else if let Some((payload, value)) = payload_attribute(line, "fmtp") {
                let apt = value
                    .split(';')
                    .find_map(|parameter| parameter.trim().strip_prefix("apt="));
                if let Some(apt) = apt {
                    section.retransmits.push((payload, apt.trim()));
                }
            }
        }
        Some(section)
    }

    fn encoding(&self, payload: &str) -> Option<&str> {
        self.encodings
            .iter()
            .find(|(known, _)| *known == payload)
            .map(|(_, encoding)| encoding.as_str())
    }

    /// Whether `payload` names a codec of its own (not protection, not retransmission).
    fn is_codec(&self, payload: &str) -> bool {
        self.encoding(payload)
            .is_none_or(|encoding| encoding != "RTX" && !is_protection(encoding))
    }

    /// Whether `payload` stays in the offer.
    fn keeps(&self, payload: &str, advertised: AdvertisedCodecs) -> bool {
        match self.encoding(payload) {
            // A payload type with no mapping is a static one; none of those was offered.
            None => false,
            Some("RTX") => self
                .retransmits
                .iter()
                .find(|(rtx, _)| *rtx == payload)
                .is_some_and(|(_, target)| {
                    self.encoding(target) != Some("RTX") && self.keeps(target, advertised)
                }),
            Some(encoding) if is_protection(encoding) => true,
            Some(encoding) => offered_for(self.media, encoding, advertised),
        }
    }

    /// Formats that name no codec, for a disabled section that keeps none: an `m=` line needs one.
    /// A payload type below 96 may name a codec without a mapping (RFC 3551), so only its dynamic
    /// ones will do, or else one that is dynamic.
    fn unmapped(&self) -> String {
        let dynamic: Vec<&str> = self
            .formats
            .iter()
            .copied()
            .filter(|payload| payload.parse::<u8>().is_ok_and(|number| number >= 96))
            .collect();
        if dynamic.is_empty() {
            "96".to_owned()
        } else {
            dynamic.join(" ")
        }
    }

    /// The name a refusal or a log line gives `payload`.
    fn label(&self, payload: &str) -> String {
        match self.encoding(payload) {
            Some(encoding) => encoding.to_owned(),
            None => format!("payload type {payload}"),
        }
    }
}

/// A line without its line ending.
fn content(line: &str) -> &str {
    line.trim_end_matches(['\r', '\n'])
}

/// How a refusal says that the offer could not be read, as opposed to naming its codecs.
pub(crate) const UNREADABLE: &str = "in a form this device could not read";

/// Cut a host offer down to the codecs this client offered to decode, or refuse it.
///
/// Every section that carries media is held to the set: `m=audio` to Opus, and `m=video` and any
/// other section on an RTP transport to the video codecs. A payload type for another codec
/// leaves the `m=` line, with any retransmission format that repeats it, so the peer connection
/// never learns of it and cannot answer it. The section's `a=rtpmap:`, `a=fmtp:` and
/// `a=rtcp-fb:` lines stay only for the payload types that do, one well-formed mapping each. A
/// section that names codecs and keeps none is refused, whichever offer of the session it
/// arrives in, unless the host has turned that section off (port 0): no media can come of it, so
/// it keeps its place in the offer and names no codec, so that it is answered as turned off too. Sections that carry no media, and
/// offers within the set, pass unchanged.
///
/// Give it the offer as the media stack writes it out again, and have the engine read the text
/// it returns.
pub fn restrict_offer(
    sdp: &str,
    advertised: AdvertisedCodecs,
) -> Result<RestrictedOffer<'_>, OfferRefused> {
    let lines: Vec<&str> = sdp.split_inclusive('\n').collect();
    let starts: Vec<usize> = (0..lines.len())
        .filter(|&index| lines[index].starts_with("m="))
        .collect();
    let mut out = String::with_capacity(sdp.len());
    let mut withheld: Vec<String> = Vec::new();
    out.extend(
        lines[..starts.first().copied().unwrap_or(lines.len())]
            .iter()
            .copied(),
    );
    for (position, &start) in starts.iter().enumerate() {
        let end = starts.get(position + 1).copied().unwrap_or(lines.len());
        let lines = &lines[start..end];
        let contents: Vec<&str> = lines.iter().map(|line| content(line)).collect();
        let Some(section) = Section::parse(&contents) else {
            out.extend(lines.iter().copied());
            continue;
        };
        let (kept, dropped): (Vec<&str>, Vec<&str>) = section
            .formats
            .iter()
            .partition(|payload| section.keeps(payload, advertised));
        let codecs = |payloads: &[&str]| {
            let mut names: Vec<String> = Vec::new();
            for payload in payloads.iter().filter(|p| section.is_codec(p)) {
                let name = section.label(payload);
                if !names.contains(&name) {
                    names.push(name);
                }
            }
            names
        };
        let none_kept = codecs(&kept).is_empty();
        if none_kept && !section.disabled && !section.formats.is_empty() {
            return Err(OfferRefused {
                media: section.media,
                offered: codecs(&dropped),
            });
        }
        for name in codecs(&dropped) {
            let name = format!("{}/{name}", section.media);
            if !withheld.contains(&name) {
                withheld.push(name);
            }
        }
        if dropped.is_empty() {
            out.push_str(lines[0]);
        } else {
            let formats = if none_kept {
                section.unmapped()
            } else {
                kept.join(" ")
            };
            out.push_str(&format!(
                "m={} {} {} {formats}",
                section.kind, section.port, section.proto,
            ));
            out.push_str(&lines[0][contents[0].len()..]);
        }
        let mut mapped: Vec<&str> = Vec::new();
        for (line, content) in lines.iter().zip(&contents).skip(1) {
            let stays = if let Some((payload, value)) = payload_attribute(content, "rtpmap") {
                let first = !mapped.contains(&payload);
                mapped.push(payload);
                first && kept.contains(&payload) && mapped_encoding(value).is_some()
            } else {
                ["fmtp", "rtcp-fb"]
                    .into_iter()
                    .find_map(|name| payload_attribute(content, name))
                    .is_none_or(|(payload, _)| payload == "*" || kept.contains(&payload))
            };
            if stays {
                out.push_str(line);
            }
        }
    }
    Ok(RestrictedOffer {
        sdp: if out == sdp {
            Cow::Borrowed(sdp)
        } else {
            Cow::Owned(out)
        },
        withheld,
    })
}

/// Offers for tests, here and in the engine's.
#[cfg(test)]
pub(crate) mod fixtures {
    /// A video offer naming `codecs` in order, each with a retransmission format, in the shape
    /// the host sends (`fixtures/quasar-wire/*/sdp/video-*.sdp`): payload types 96 and 97 for
    /// the first codec, 98 and 99 for the second, and so on.
    pub(crate) fn video_offer(codecs: &[&str]) -> String {
        let mut formats = Vec::new();
        let mut attributes = String::new();
        for (index, codec) in codecs.iter().enumerate() {
            let payload = 96 + 2 * index;
            let rtx = payload + 1;
            let parameters = match codec.to_ascii_uppercase().as_str() {
                "H264" => "level-asymmetry-allowed=1;packetization-mode=1;profile-level-id=42e02a",
                "AV1" => "profile=0",
                _ => "profile-id=1",
            };
            formats.push(payload.to_string());
            formats.push(rtx.to_string());
            attributes.push_str(&format!(
                "a=rtpmap:{payload} {codec}/90000\r\n\
                 a=fmtp:{payload} {parameters}\r\n\
                 a=rtcp-fb:{payload} nack\r\n\
                 a=rtcp-fb:{payload} nack pli\r\n\
                 a=rtpmap:{rtx} rtx/90000\r\n\
                 a=fmtp:{rtx} apt={payload};rtx-time=125\r\n"
            ));
        }
        format!(
            "v=0\r\no=- 0 0 IN IP4 192.0.2.1\r\ns=-\r\nt=0 0\r\na=group:BUNDLE 0 1\r\n\
             m=video 9 UDP/TLS/RTP/SAVPF {}\r\nc=IN IP4 192.0.2.1\r\na=mid:0\r\na=sendonly\r\n\
             a=rtcp-mux\r\n{attributes}\
             a=extmap:6 http://www.webrtc.org/experiments/rtp-hdrext/abs-capture-time\r\n\
             m=application 9 UDP/DTLS/SCTP webrtc-datachannel\r\nc=IN IP4 192.0.2.1\r\n\
             a=mid:1\r\na=sctp-port:5000\r\n",
            formats.join(" ")
        )
    }

    /// The encoding names an SDP maps in its video section, upper-cased, in order.
    pub(crate) fn video_encodings(sdp: &str) -> Vec<String> {
        let mut in_video = false;
        let mut names = Vec::new();
        for line in sdp.lines() {
            if let Some(media) = line.strip_prefix("m=") {
                in_video = media.starts_with("video");
            } else if in_video {
                if let Some((_, value)) = super::payload_attribute(line, "rtpmap") {
                    names.push(value.split('/').next().unwrap().to_ascii_uppercase());
                }
            }
        }
        names
    }
}

#[cfg(test)]
mod tests {
    use super::fixtures::{video_encodings, video_offer};
    use super::*;

    const H264_ONLY: AdvertisedCodecs = AdvertisedCodecs::protocol_floor();
    const ALL: AdvertisedCodecs = AdvertisedCodecs {
        h264: true,
        hevc: true,
        av1: true,
    };

    fn only(name: &str) -> AdvertisedCodecs {
        AdvertisedCodecs {
            h264: name == "H264",
            hevc: name == "H265",
            av1: name == "AV1",
        }
    }

    #[test]
    fn each_codec_is_accepted_only_when_it_was_offered() {
        for codec in ["H264", "H265", "AV1"] {
            let offer = video_offer(&[codec]);
            let accepted = restrict_offer(&offer, only(codec)).unwrap();
            assert!(
                matches!(accepted.sdp, Cow::Borrowed(_)) && accepted.withheld.is_empty(),
                "{codec}: an offer within the set is applied as it came"
            );
            for other in ["H264", "H265", "AV1"].into_iter().filter(|o| *o != codec) {
                assert_eq!(
                    restrict_offer(&offer, only(other)).unwrap_err(),
                    OfferRefused::codec("video", codec),
                    "{codec} offered to a client that offered only {other}"
                );
            }
            assert_eq!(
                restrict_offer(&offer, AdvertisedCodecs::none()).unwrap_err(),
                OfferRefused::codec("video", codec)
            );
        }
    }

    #[test]
    fn hevc_is_one_codec_under_either_name() {
        let offer = video_offer(&["HEVC"]);
        assert!(restrict_offer(&offer, only("H265")).is_ok());
        assert!(restrict_offer(&offer, H264_ONLY).is_err());
        assert!(restrict_offer(&video_offer(&["h265"]), only("H265")).is_ok());
    }

    #[test]
    fn a_mixed_offer_keeps_only_the_offered_codecs() {
        let offer = video_offer(&["H265", "H264", "AV1"]);
        let restricted = restrict_offer(&offer, H264_ONLY).unwrap();
        assert_eq!(restricted.withheld, ["video/H265", "video/AV1"]);
        assert_eq!(video_encodings(&restricted.sdp), ["H264", "RTX"]);
        assert!(
            restricted
                .sdp
                .contains("m=video 9 UDP/TLS/RTP/SAVPF 98 99\r\n"),
            "{}",
            restricted.sdp
        );
        // Nothing about a withheld payload type is left, its retransmission format included.
        for payload in ["96", "97", "100", "101"] {
            for attribute in ["rtpmap", "fmtp", "rtcp-fb"] {
                assert!(
                    !restricted
                        .sdp
                        .contains(&format!("a={attribute}:{payload} ")),
                    "a={attribute}:{payload} survived:\n{}",
                    restricted.sdp
                );
            }
        }
        // Everything else is the offer, byte for byte.
        let expected: String = offer
            .split_inclusive('\n')
            .filter(|line| {
                !["96", "97", "100", "101"].iter().any(|payload| {
                    ["rtpmap", "fmtp", "rtcp-fb"]
                        .iter()
                        .any(|a| line.starts_with(&format!("a={a}:{payload} ")))
                })
            })
            .map(|line| {
                if line.starts_with("m=video") {
                    "m=video 9 UDP/TLS/RTP/SAVPF 98 99\r\n"
                } else {
                    line
                }
            })
            .collect();
        assert_eq!(restricted.sdp, expected);

        let all = restrict_offer(&offer, ALL).unwrap();
        assert!(matches!(all.sdp, Cow::Borrowed(_)));
    }

    #[test]
    fn codecs_nobody_offered_are_withheld_or_refused() {
        // VP9 and a static payload type have no branch in this client at all.
        let offer = "v=0\r\nm=video 9 UDP/TLS/RTP/SAVPF 96 98 34\r\na=mid:0\r\n\
                     a=rtpmap:96 VP9/90000\r\na=rtpmap:98 H264/90000\r\n";
        let restricted = restrict_offer(offer, ALL).unwrap();
        assert_eq!(restricted.withheld, ["video/VP9", "video/payload type 34"]);
        assert!(restricted
            .sdp
            .contains("m=video 9 UDP/TLS/RTP/SAVPF 98\r\n"));
        assert_eq!(
            restrict_offer(
                "v=0\r\nm=video 9 UDP/TLS/RTP/SAVPF 96 34\r\na=rtpmap:96 VP9/90000\r\n",
                ALL
            )
            .unwrap_err(),
            OfferRefused {
                media: "video",
                offered: vec!["VP9".into(), "payload type 34".into()],
            }
        );
    }

    #[test]
    fn protection_formats_stay_and_cannot_stand_in_for_a_codec() {
        let offer = "v=0\r\nm=video 9 UDP/TLS/RTP/SAVPF 96 97 98 99 100\r\na=mid:0\r\n\
                     a=rtpmap:96 H264/90000\r\na=rtpmap:97 rtx/90000\r\na=fmtp:97 apt=96\r\n\
                     a=rtpmap:98 red/90000\r\na=rtpmap:99 ulpfec/90000\r\n\
                     a=rtpmap:100 rtx/90000\r\na=fmtp:100 apt=98\r\n";
        let kept = restrict_offer(offer, H264_ONLY).unwrap();
        assert!(matches!(kept.sdp, Cow::Borrowed(_)));
        // With H.264 gone, protection and retransmission alone are not an offer.
        assert_eq!(
            restrict_offer(offer, only("H265")).unwrap_err(),
            OfferRefused::codec("video", "H264")
        );
        // A retransmission format that repeats nothing kept, or names itself, leaves.
        let orphan = "v=0\r\nm=video 9 UDP/TLS/RTP/SAVPF 96 97 98\r\na=rtpmap:96 H264/90000\r\n\
                      a=rtpmap:97 rtx/90000\r\na=rtpmap:98 rtx/90000\r\na=fmtp:98 apt=98\r\n";
        let restricted = restrict_offer(orphan, H264_ONLY).unwrap();
        assert!(restricted
            .sdp
            .contains("m=video 9 UDP/TLS/RTP/SAVPF 96\r\n"));
        assert!(restricted.withheld.is_empty(), "no codec was withheld");
    }

    #[test]
    fn audio_is_opus_and_nothing_else() {
        let opus = "v=0\r\nm=audio 9 UDP/TLS/RTP/SAVPF 111\r\na=mid:0\r\n\
                    a=rtpmap:111 opus/48000/2\r\na=fmtp:111 minptime=10;useinbandfec=1\r\n";
        assert!(matches!(
            restrict_offer(opus, AdvertisedCodecs::none()).unwrap().sdp,
            Cow::Borrowed(_)
        ));
        let mixed = "v=0\r\nm=audio 9 UDP/TLS/RTP/SAVPF 111 0 8\r\na=mid:0\r\n\
                     a=rtpmap:111 opus/48000/2\r\na=rtpmap:0 PCMU/8000\r\n";
        let restricted = restrict_offer(mixed, H264_ONLY).unwrap();
        assert_eq!(restricted.withheld, ["audio/PCMU", "audio/payload type 8"]);
        assert!(restricted
            .sdp
            .contains("m=audio 9 UDP/TLS/RTP/SAVPF 111\r\n"));
        assert!(!restricted.sdp.contains("PCMU"));
        assert_eq!(
            restrict_offer(
                "v=0\r\nm=audio 9 UDP/TLS/RTP/SAVPF 0\r\na=rtpmap:0 PCMU/8000\r\n",
                ALL
            )
            .unwrap_err(),
            OfferRefused::codec("audio", "PCMU")
        );
    }

    #[test]
    fn every_section_is_held_to_the_set_and_other_kinds_pass() {
        // A second video section with a codec outside the set refuses the whole offer.
        let two = format!(
            "{}m=video 9 UDP/TLS/RTP/SAVPF 120\na=mid:2\na=rtpmap:120 AV1/90000\n",
            video_offer(&["H264"])
        );
        assert_eq!(
            restrict_offer(&two, H264_ONLY).unwrap_err(),
            OfferRefused::codec("video", "AV1")
        );
        // The data channel section, bare line feeds and a missing final newline are untouched.
        let bare = "v=0\nm=application 9 UDP/DTLS/SCTP webrtc-datachannel\na=mid:0\n\
                    m=video 9 UDP/TLS/RTP/SAVPF 96 98\na=rtpmap:96 H265/90000\na=rtpmap:98 H264/90000";
        assert_eq!(
            restrict_offer(bare, H264_ONLY).unwrap().sdp,
            "v=0\nm=application 9 UDP/DTLS/SCTP webrtc-datachannel\na=mid:0\n\
             m=video 9 UDP/TLS/RTP/SAVPF 98\na=rtpmap:98 H264/90000"
        );
    }

    /// A payload type has one spelling and one mapping. A second spelling, a second mapping or a
    /// mapping that is not `name/rate` cannot give a kept payload type another codec.
    #[test]
    fn a_payload_type_keeps_one_well_formed_mapping() {
        let head = "v=0\r\nm=video 9 UDP/TLS/RTP/SAVPF 96\r\n";
        let clean = format!("{head}a=rtpmap:96 H264/90000\r\n");
        for extra in [
            "a=rtpmap:096 H265/90000\r\n",
            "a=rtpmap: 96 H265/90000\r\n",
            "a=rtpmap:+96 H265/90000\r\n",
            "a=rtpmap:97 H265/90000\r\n",
            "a=fmtp:096 profile-id=1\r\n",
        ] {
            let offer = format!("{head}{extra}a=rtpmap:96 H264/90000\r\n");
            assert_eq!(
                restrict_offer(&offer, H264_ONLY).unwrap().sdp,
                clean,
                "{extra:?}"
            );
        }
        let twice = format!("{clean}a=rtpmap:96 H265/90000\r\n");
        assert_eq!(restrict_offer(&twice, H264_ONLY).unwrap().sdp, clean);
        // The first mapping decides, so an offer that maps H.265 first is an H.265 offer.
        let first = format!("{head}a=rtpmap:96 H265/90000\r\na=rtpmap:96 H264/90000\r\n");
        assert!(restrict_offer(&first, H264_ONLY).is_err());
        for mapping in [
            "a=rtpmap:96\tH264/90000 H265/90000",
            "a=rtpmap:96 H264",
            "a=rtpmap:96 H264/90000 H265/90000",
            "a=rtpmap:96 H264/90000/1/2",
            "a=rtpmap:96 H264 /90000",
            "a=rtpmap:96 H264/90000 x",
        ] {
            assert!(
                restrict_offer(&format!("{head}{mapping}\r\n"), H264_ONLY).is_err(),
                "{mapping:?}"
            );
        }
        // Spaces around the mapping change nothing.
        for (mapping, codec) in [
            ("a=rtpmap:96  H264/90000", "H264"),
            ("a=rtpmap:96 H264/90000 ", "H264"),
            ("a=rtpmap:96   H264/90000/1  ", "H264"),
            ("a=rtpmap:96  H265/90000 ", "H265"),
        ] {
            let offer = format!("{head}{mapping}\r\n");
            assert_eq!(
                restrict_offer(&offer, only(codec)).unwrap().sdp,
                offer,
                "{mapping:?}"
            );
            let other = if codec == "H264" { "H265" } else { "H264" };
            assert_eq!(
                restrict_offer(&offer, only(other)).unwrap_err(),
                OfferRefused::codec("video", codec),
                "{mapping:?}"
            );
        }
        for formats in ["096", "96x", "+96", "224"] {
            let offer = format!(
                "v=0\r\nm=video 9 UDP/TLS/RTP/SAVPF {formats}\r\na=rtpmap:{formats} H264/90000\r\n"
            );
            assert!(restrict_offer(&offer, H264_ONLY).is_err(), "{formats}");
        }
        // The kind is recognised in any case, and whatever the transport is called.
        for line in [
            "m=VIDEO 9 UDP/TLS/RTP/SAVPF 96",
            "m=video 9 udp/tls/other 96",
        ] {
            let offer = format!("v=0\r\n{line}\r\na=rtpmap:96 H265/90000\r\n");
            assert!(restrict_offer(&offer, H264_ONLY).is_err(), "{line}");
        }
    }

    /// Any section on an RTP transport is held to the video codecs, whatever it calls itself.
    #[test]
    fn an_rtp_section_of_another_kind_is_held_to_the_video_codecs() {
        for kind in ["text", "image", "application"] {
            let section = |codec: &str| {
                format!(
                    "{}m={kind} 9 UDP/TLS/RTP/SAVPF 98 99\r\na=mid:2\r\n\
                     a=rtpmap:98 {codec}/90000\r\na=rtpmap:99 H264/90000\r\n",
                    video_offer(&["H264"])
                )
            };
            let restricted = restrict_offer(&section("H265"), H264_ONLY)
                .unwrap()
                .sdp
                .into_owned();
            assert!(!restricted.contains("H265"), "{kind}:\n{restricted}");
            assert!(
                restricted.contains(&format!("m={kind} 9 UDP/TLS/RTP/SAVPF 99\r\n")),
                "{kind}:\n{restricted}"
            );
            let refused = section("H265").replace(" 98 99\r\n", " 98\r\n");
            assert_eq!(
                restrict_offer(&refused, H264_ONLY).unwrap_err(),
                OfferRefused::codec("video", "H265"),
                "{kind}"
            );
        }
    }

    /// A section the host turned off refuses nothing and maps nothing this client did not offer.
    /// One that is only bundled with another (`a=bundle-only`) is as live as that one.
    #[test]
    fn a_disabled_section_refuses_nothing_and_loses_its_mappings() {
        let off = "m=video 0 UDP/TLS/RTP/SAVPF 98 99\r\na=mid:2\r\na=inactive\r\n";
        let mappings = "a=rtpmap:98 H265/90000\r\na=rtpmap:99 rtx/90000\r\na=fmtp:99 apt=98\r\n";
        let live = video_offer(&["H264"]);
        let restricted = restrict_offer(&format!("{live}{off}{mappings}"), H264_ONLY)
            .unwrap()
            .sdp
            .into_owned();
        assert_eq!(restricted, format!("{live}{off}"));
        let bundled = format!("{live}{off}a=bundle-only\r\n{mappings}");
        assert_eq!(
            restrict_offer(&bundled, H264_ONLY).unwrap_err(),
            OfferRefused::codec("video", "H265")
        );
        // A payload type that names a codec by its number alone goes too.
        for (formats, left) in [("0 8", "96"), ("26 98", "98"), ("0 98 99", "98 99")] {
            for kind in ["audio", "video"] {
                let section = |formats: &str| {
                    format!("{live}m={kind} 0 UDP/TLS/RTP/SAVPF {formats}\r\na=mid:2\r\n")
                };
                let offer = section(formats);
                assert_eq!(
                    restrict_offer(&offer, H264_ONLY).unwrap().sdp,
                    section(left),
                    "{kind} {formats}"
                );
            }
        }
        // Within the set, it is left as it came.
        let within = format!("{live}{off}{mappings}").replace("H265", "H264");
        assert_eq!(restrict_offer(&within, H264_ONLY).unwrap().sdp, within);
    }

    #[test]
    fn the_set_comes_from_the_report_and_falls_back_to_the_floor() {
        let reported = CodecMap {
            h264: true,
            hevc: true,
            av1: false,
            vp9: true,
        };
        let set = AdvertisedCodecs::from_report(Some(reported));
        assert!(set.allows("h264") && set.allows("HEVC") && set.allows("H265"));
        assert!(!set.allows("AV1") && !set.allows("VP9") && !set.allows("pyrowave"));
        assert_eq!(AdvertisedCodecs::from_report(None), H264_ONLY);
        assert_eq!(
            AdvertisedCodecs::from_report(Some(CodecMap::none())),
            AdvertisedCodecs::none()
        );
        assert_eq!(
            ALL.for_webtransport(),
            AdvertisedCodecs { av1: false, ..ALL }
        );
    }

    #[test]
    fn a_refusal_names_what_was_offered() {
        assert_eq!(
            OfferRefused::codec("video", "H265").to_string(),
            "the host offered video as H265, which this device did not offer to play"
        );
        assert_eq!(
            OfferRefused::unreadable("video").to_string(),
            "the host offered video in a form this device could not read"
        );
    }
}
