//! Stable, media-engine-independent projections of Quasar's runtime wire.
//!
//! Raw SDP is unsuitable as a compatibility key: every offer contains credentials,
//! fingerprints, addresses, candidates, session identifiers, and non-semantic declaration order.
//! [`normalize_sdp`] retains negotiation-significant ordering such as the BUNDLE tag and payload
//! preference, plus the other semantics Photon needs to compare across
//! fixture replay and live candidate runs. The returned value is deterministic and safe to
//! retain; it never contains ICE credentials, DTLS fingerprints, candidates, addresses, SSRCs,
//! or track identifiers.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::signaling::{IceCandidate, PeerConnectionId};

/// One canonical client-visible signaling WebSocket frame.
///
/// Fixture-only SDP file references are resolved before this type is decoded. Values of this type
/// are therefore directly serializable to Quasar's signaling transport.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum SignalingFrame {
    Offer {
        sdp: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pc: Option<PeerConnectionId>,
        /// Which offer this is on its `pc` (amendment 111): a positive integer that increases
        /// with each new offer the host makes on that `pc`. Optional; a host written before
        /// amendment 111 never sends it. A value that is not a positive integer reads as absent.
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "positive_integer"
        )]
        offer_seq: Option<u64>,
    },
    Answer {
        sdp: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pc: Option<PeerConnectionId>,
        /// The `offer_seq` of the offer this answers, echoed when that offer carried one
        /// (amendment 111). Omitted otherwise, so an answer to an older host is unchanged.
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "positive_integer"
        )]
        offer_seq: Option<u64>,
        /// The host→client message types this peer connection handles (amendment 111's
        /// erratum), e.g. `["transport_failed"]`. The host records it per `pc` peer when it
        /// applies the answer, and sends such a type only to a peer that declared it. Omitted
        /// when `None`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        accepts: Option<Vec<String>>,
    },
    Ice {
        candidate: IceCandidate,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pc: Option<PeerConnectionId>,
    },
    #[serde(rename = "restart_ice")]
    RestartIce {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pc: Option<PeerConnectionId>,
    },
    /// `{"type":"error","message":…}`, in either direction.
    ///
    /// Amendment 42 lets a host `error` carry `code` and `pc`, and amendment 54 adds the
    /// `taken_over` code. Both fields are optional; `pc` absent means `"video"`.
    Error {
        message: String,
        /// Why the host sent it, when it says. An open set: see [`SignalingErrorCode`].
        #[serde(default, skip_serializing_if = "Option::is_none")]
        code: Option<SignalingErrorCode>,
        /// The PeerConnection the error is about. Absent means video (amendment 42).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pc: Option<PeerConnectionId>,
    },
    Bye,
    /// `{"type":"transport_failed","pc":…,"reason":…}`, host → client (amendment 111): the ICE
    /// agent of that `pc`'s host transport has failed, so `restart_ice` cannot recover it and
    /// only new peer connections can (amendment 110).
    #[serde(rename = "transport_failed")]
    TransportFailed {
        /// Absent means video.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pc: Option<PeerConnectionId>,
        /// As the host sent it, for the log. `ice_failed` is the only value amendment 111
        /// defines; a client reads any other one, or none, as `ice_failed`.
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "any_string"
        )]
        reason: Option<String>,
    },
}

/// An optional field that must be a positive integer; anything else reads as absent rather than
/// failing the whole frame, since an optional field is never worth ending the session over.
fn positive_integer<'de, D>(deserializer: D) -> Result<Option<u64>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = Option::<serde_json::Value>::deserialize(deserializer)?;
    Ok(value
        .and_then(|value| value.as_u64())
        .filter(|value| *value > 0))
}

/// An optional string field, read leniently: a value that is not a string reads as absent. Kept
/// short and escaped, since it goes to the log.
fn any_string<'de, D>(deserializer: D) -> Result<Option<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = Option::<serde_json::Value>::deserialize(deserializer)?;
    Ok(value
        .as_ref()
        .and_then(serde_json::Value::as_str)
        .map(loggable))
}

/// A host-supplied string made fit for one log line: at most 64 characters, with control
/// characters (a newline that would forge a second line, a terminal escape) and quotes escaped.
fn loggable(text: &str) -> String {
    text.chars()
        .take(64)
        .collect::<String>()
        .escape_debug()
        .to_string()
}

impl SignalingFrame {
    /// The PeerConnection this frame belongs to, for routing it to that PeerConnection's driver.
    ///
    /// Every frame that carries `pc` is routed by it, `error` included: an amendment-42 refusal
    /// on `pc:"audio"` is about the audio PeerConnection, and attributing it to video blames the
    /// wrong stream. `pc` absent means `"video"` (`signaling.md` #304 and amendment 42), and `bye`
    /// has no `pc` at all.
    pub fn peer(&self) -> PeerConnectionId {
        match self {
            SignalingFrame::Offer { pc, .. }
            | SignalingFrame::Answer { pc, .. }
            | SignalingFrame::Ice { pc, .. }
            | SignalingFrame::RestartIce { pc }
            | SignalingFrame::Error { pc, .. }
            | SignalingFrame::TransportFailed { pc, .. } => pc.unwrap_or_default(),
            SignalingFrame::Bye => PeerConnectionId::Video,
        }
    }
}

/// An inbound signaling text frame, as this build reads it.
#[derive(Debug, Clone, PartialEq)]
pub enum InboundFrame {
    /// A frame of a type this build knows.
    Known(SignalingFrame),
    /// A frame whose `type` this build does not know, named here for the log (escaped, at most 64
    /// characters: the host wrote it). The protocol adds message types by amendment (amendment
    /// 111's `transport_failed`, for one) and a client ignores a type it does not know, so the
    /// socket and the session stay up.
    Unknown(String),
}

/// The `type` values [`SignalingFrame`] decodes.
const KNOWN_FRAME_TYPES: [&str; 7] = [
    "offer",
    "answer",
    "ice",
    "restart_ice",
    "error",
    "bye",
    "transport_failed",
];

/// Decodes one inbound signaling text frame. A frame of an unknown `type` is
/// [`InboundFrame::Unknown`], not an error; a frame that is not JSON, has no string `type`, or is
/// a known type of the wrong shape is still an error. Unknown fields on a known type are ignored.
pub fn decode_inbound(text: &str) -> Result<InboundFrame, serde_json::Error> {
    let value: serde_json::Value = serde_json::from_str(text)?;
    if let Some(kind) = value.get("type").and_then(serde_json::Value::as_str) {
        if !KNOWN_FRAME_TYPES.contains(&kind) {
            return Ok(InboundFrame::Unknown(loggable(kind)));
        }
    }
    serde_json::from_value(value).map(InboundFrame::Known)
}

/// The `code` on a signaling `error` frame (amendments 42 and 54, `signaling.md`).
///
/// `code` is an open string on the wire: a client "treats an `error` with no `code`, or a `code` it
/// does not know, as before". A value this build does not know is therefore kept verbatim in
/// [`SignalingErrorCode::Other`] rather than refused, so the frame still decodes and the code
/// still reaches a log.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "String", into = "String")]
pub enum SignalingErrorCode {
    /// `taken_over` (amendment 54): a WebTransport client took the session over. The control
    /// plane closes the socket with `4410` after relaying it, and the client treats the frame as
    /// that close: it does not mint a token or reconnect.
    TakenOver,
    /// `takeover_abandoned` (amendment 42): on a transport that replaced another for this client,
    /// the client's answer could not be applied, or on `pc:"video"` it rejected the video m-line.
    /// The session and the socket stay up; the client gets no media on that `pc`.
    TakeoverAbandoned,
    /// `takeover_rate_limited` (amendment 42): the host ignored the client's answer as a new
    /// peer's because that `pc` is past amendment 27's bound (6 in 60 s). The session and the
    /// socket stay up; the client gets no media on that `pc`.
    TakeoverRateLimited,
    /// A code this build does not know, kept as the host sent it.
    Other(String),
}

impl SignalingErrorCode {
    /// The wire value.
    pub fn as_str(&self) -> &str {
        match self {
            SignalingErrorCode::TakenOver => "taken_over",
            SignalingErrorCode::TakeoverAbandoned => "takeover_abandoned",
            SignalingErrorCode::TakeoverRateLimited => "takeover_rate_limited",
            SignalingErrorCode::Other(code) => code,
        }
    }
}

impl From<String> for SignalingErrorCode {
    fn from(code: String) -> Self {
        match code.as_str() {
            "taken_over" => SignalingErrorCode::TakenOver,
            "takeover_abandoned" => SignalingErrorCode::TakeoverAbandoned,
            "takeover_rate_limited" => SignalingErrorCode::TakeoverRateLimited,
            _ => SignalingErrorCode::Other(code),
        }
    }
}

impl From<SignalingErrorCode> for String {
    fn from(code: SignalingErrorCode) -> Self {
        match code {
            SignalingErrorCode::Other(code) => code,
            known => known.as_str().to_owned(),
        }
    }
}

/// A deterministic, secret-free projection of one SDP offer or answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SdpSignature {
    /// MIDs named by the session's BUNDLE group. The first MID is the BUNDLE tag, so order is
    /// preserved rather than normalized away.
    pub bundle: Vec<String>,
    /// Media sections in m-line order. Order is meaningful when matching an answer.
    pub media: Vec<MediaSignature>,
}

/// Negotiation semantics retained for one SDP media section.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MediaSignature {
    /// `video`, `audio`, or `application`.
    pub kind: String,
    /// Transport profile from the m-line, such as `UDP/TLS/RTP/SAVPF`.
    pub protocol: String,
    /// Formats/payload types advertised by the m-line in preference order.
    pub formats: Vec<String>,
    /// The stable media identifier, when supplied.
    pub mid: Option<String>,
    /// Effective media direction, including an inherited session-level direction.
    pub direction: Option<Direction>,
    /// RTP codec descriptions keyed by payload type.
    pub codecs: BTreeMap<u16, CodecSignature>,
    /// RTP header-extension URIs. Numeric IDs and declaration order are intentionally ignored.
    pub extensions: BTreeSet<String>,
    /// Safe boolean media attributes whose presence affects transport behavior.
    pub attributes: BTreeSet<String>,
    /// SCTP port for an application/DataChannel section.
    pub sctp_port: Option<u16>,
    /// Maximum DataChannel message size, when advertised.
    pub max_message_size: Option<u64>,
    /// The m-line's port is 0: an answer that rejects this media section (RFC 3264 §6).
    /// Omitted from the serialized form when `false`, so existing goldens are unchanged.
    #[serde(default, skip_serializing_if = "is_false")]
    pub rejected: bool,
}

fn is_false(value: &bool) -> bool {
    !*value
}

impl MediaSignature {
    /// Whether this section declines the media: rejected (port 0) or `a=inactive`. Amendment 42:
    /// a client that "rejects the video m-line (port 0 or `a=inactive`)" is one that cannot decode
    /// the session's codec, and "the client can tell that case from its own answer".
    pub fn declines_media(&self) -> bool {
        self.rejected || self.direction == Some(Direction::Inactive)
    }
}

/// One RTP codec and its negotiation parameters.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CodecSignature {
    /// Canonical uppercase codec name (`H264`, `H265`, `AV1`, `OPUS`, ...).
    pub name: String,
    /// RTP clock rate in hertz.
    pub clock_rate: u32,
    /// Optional channel count from `rtpmap` (Opus commonly uses two).
    pub channels: Option<u16>,
    /// Sorted fmtp parameters. Parameter names are normalized to lowercase.
    pub fmtp: BTreeMap<String, String>,
    /// Sorted RTCP feedback values, excluding the payload-type prefix.
    pub rtcp_feedback: BTreeSet<String>,
}

/// SDP media direction.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Direction {
    SendRecv,
    SendOnly,
    RecvOnly,
    Inactive,
}

/// A malformed line that prevents a reliable semantic projection.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum SdpError {
    #[error("line {line}: malformed media declaration")]
    MalformedMedia { line: usize },
    #[error("SDP has no media declarations")]
    NoMedia,
    #[error("line {line}: malformed {attribute} attribute")]
    MalformedAttribute {
        line: usize,
        attribute: &'static str,
    },
    #[error("line {line}: {attribute} references undeclared payload type {payload_type}")]
    UnknownPayloadType {
        line: usize,
        attribute: &'static str,
        payload_type: u16,
    },
}

/// Why an SDP answer cannot be sent: its DTLS fingerprint line is absent or malformed.
///
/// Amendments 29, 30 and 43: the host drops the input DataChannel, the microphone and RTCP
/// feedback when the answer's `a=fingerprint` is missing or does not match the DTLS certificate,
/// while video and audio keep working. A silent session is the failure this type exists to
/// prevent, so each case names what was wrong.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum AnswerFingerprintError {
    #[error("answer declares no media section")]
    NoMedia,
    #[error("answer has no m-section with mid {mid} (first in the BUNDLE group)")]
    BundleMidNotFound { mid: String },
    #[error("first m-section of the BUNDLE group (mid {mid}) carries no a=fingerprint line, and there is no session-level one")]
    Missing { mid: String },
    #[error("a=fingerprint uses hash {algorithm:?}, expected sha-256")]
    WrongAlgorithm { algorithm: String },
    #[error("a=fingerprint value is not 32 upper-case colon-separated hex bytes: {value:?}")]
    Malformed { value: String },
}

/// Assert the answer's `a=fingerprint:sha-256 XX:XX:...` line (upper-case, colon-separated, 32
/// bytes) is present in the first m-section of the BUNDLE group, and return the value.
///
/// With no BUNDLE group the first m-section stands in. When that section carries no fingerprint,
/// the first session-level `a=fingerprint` counts instead, as the host does (amendment 29,
/// `signaling.md`). Only the section the host uses for DTLS is checked.
///
/// Stricter than the host on one point: only `sha-256` is accepted (the host also takes `sha-1`
/// and `sha-512`). webrtcbin emits `sha-256`, and the ticket (P06-011) asks for it.
pub fn require_answer_fingerprint(sdp: &str) -> Result<String, AnswerFingerprintError> {
    // (mid, fingerprint values) per m-section, in order.
    let mut sections: Vec<(Option<String>, Vec<String>)> = Vec::new();
    let mut bundle_first: Option<String> = None;
    let mut session_level: Vec<String> = Vec::new();
    for raw in sdp.lines() {
        let line = raw.trim();
        if line.starts_with("m=") {
            sections.push((None, Vec::new()));
        } else if let Some(group) = line.strip_prefix("a=group:BUNDLE") {
            bundle_first = group.split_whitespace().next().map(str::to_owned);
        } else if let Some(section) = sections.last_mut() {
            if let Some(mid) = line.strip_prefix("a=mid:") {
                section.0 = Some(mid.trim().to_owned());
            } else if let Some(value) = line.strip_prefix("a=fingerprint:") {
                section.1.push(value.to_owned());
            }
        } else if let Some(value) = line.strip_prefix("a=fingerprint:") {
            session_level.push(value.to_owned());
        }
    }
    let first = sections.first().ok_or(AnswerFingerprintError::NoMedia)?;
    let (mid, values) = match &bundle_first {
        Some(mid) => sections
            .iter()
            .find(|(m, _)| m.as_deref() == Some(mid.as_str()))
            .map(|(_, v)| (mid.clone(), v))
            .ok_or_else(|| AnswerFingerprintError::BundleMidNotFound { mid: mid.clone() })?,
        None => (first.0.clone().unwrap_or_default(), &first.1),
    };
    let value = values
        .first()
        .or(session_level.first())
        .ok_or(AnswerFingerprintError::Missing { mid })?;
    let (algorithm, hex) = value.split_once(' ').unwrap_or((value.as_str(), ""));
    if algorithm != "sha-256" {
        return Err(AnswerFingerprintError::WrongAlgorithm {
            algorithm: algorithm.to_owned(),
        });
    }
    let hex = hex.trim();
    let groups: Vec<&str> = hex.split(':').collect();
    let well_formed = groups.len() == 32
        && groups
            .iter()
            .all(|g| g.len() == 2 && g.bytes().all(|b| matches!(b, b'0'..=b'9' | b'A'..=b'F')));
    if !well_formed {
        return Err(AnswerFingerprintError::Malformed {
            value: hex.to_owned(),
        });
    }
    Ok(hex.to_owned())
}

/// Project SDP into the deterministic semantics used by fixture and live-conformance checks.
///
/// The projection deliberately ignores all `o=`, `c=`, `t=`, ICE, candidate, fingerprint,
/// setup, SSRC, MSID, and track identity lines. JSON serialization of the result is therefore
/// suitable for checked-in evidence, unlike serialization of the source SDP.
pub fn normalize_sdp(sdp: &str) -> Result<SdpSignature, SdpError> {
    let mut signature = SdpSignature {
        bundle: Vec::new(),
        media: Vec::new(),
    };
    // RFC 4566: absent direction is sendrecv. Recording the effective value makes implicit and
    // explicit defaults compare identically.
    let mut session_direction = Some(Direction::SendRecv);

    for (index, raw_line) in sdp.lines().enumerate() {
        let line_number = index + 1;
        let line = raw_line.trim_end_matches('\r').trim();

        if let Some(group) = line.strip_prefix("a=group:BUNDLE ") {
            signature.bundle = group.split_whitespace().map(str::to_owned).collect();
            continue;
        }

        // Port 0 with `a=bundle-only` is a section carried on the BUNDLE transport, not a
        // rejected one (RFC 9143 §7).
        if line == "a=bundle-only" {
            if let Some(media) = signature.media.last_mut() {
                media.rejected = false;
            }
        }

        if let Some(direction) = parse_direction(line) {
            if let Some(media) = signature.media.last_mut() {
                media.direction = Some(direction);
            } else {
                session_direction = Some(direction);
            }
            continue;
        }

        if let Some(declaration) = line.strip_prefix("m=") {
            let mut fields = declaration.split_whitespace();
            let Some(kind) = fields.next() else {
                return Err(SdpError::MalformedMedia { line: line_number });
            };
            let Some(port) = fields.next() else {
                return Err(SdpError::MalformedMedia { line: line_number });
            };
            let Some(protocol) = fields.next() else {
                return Err(SdpError::MalformedMedia { line: line_number });
            };
            let formats = fields.map(str::to_owned).collect();
            signature.media.push(MediaSignature {
                kind: kind.to_owned(),
                protocol: protocol.to_owned(),
                formats,
                mid: None,
                direction: session_direction,
                codecs: BTreeMap::new(),
                extensions: BTreeSet::new(),
                attributes: BTreeSet::new(),
                sctp_port: None,
                max_message_size: None,
                // Port 0 rejects the m-line (RFC 3264 §6). The port itself is volatile and stays
                // out of the projection; only the rejection is meaningful.
                rejected: port == "0",
            });
            continue;
        }

        if !line.starts_with("a=") {
            continue;
        }

        let Some(media) = signature.media.last_mut() else {
            // Session-level attributes other than BUNDLE are outside Photon's comparison key.
            continue;
        };

        if let Some(mid) = line.strip_prefix("a=mid:") {
            media.mid = Some(mid.to_owned());
        } else if let Some(value) = line.strip_prefix("a=rtpmap:") {
            let (payload_type, encoding) = split_attribute(value, line_number, "rtpmap")?;
            let payload_type = parse_payload_type(payload_type, line_number, "rtpmap")?;
            let mut encoding = encoding.split('/');
            let Some(name) = encoding.next().filter(|value| !value.is_empty()) else {
                return Err(SdpError::MalformedAttribute {
                    line: line_number,
                    attribute: "rtpmap",
                });
            };
            let Some(clock_rate) = encoding.next().and_then(|value| value.parse().ok()) else {
                return Err(SdpError::MalformedAttribute {
                    line: line_number,
                    attribute: "rtpmap",
                });
            };
            let channels = encoding.next().and_then(|value| value.parse().ok());
            media.codecs.insert(
                payload_type,
                CodecSignature {
                    name: name.to_ascii_uppercase(),
                    clock_rate,
                    channels,
                    fmtp: BTreeMap::new(),
                    rtcp_feedback: BTreeSet::new(),
                },
            );
        } else if let Some(value) = line.strip_prefix("a=fmtp:") {
            let (payload_type, parameters) = split_attribute(value, line_number, "fmtp")?;
            let payload_type = parse_payload_type(payload_type, line_number, "fmtp")?;
            let Some(codec) = media.codecs.get_mut(&payload_type) else {
                return Err(SdpError::UnknownPayloadType {
                    line: line_number,
                    attribute: "fmtp",
                    payload_type,
                });
            };
            for parameter in parameters.split(';').map(str::trim) {
                if parameter.is_empty() {
                    continue;
                }
                let (name, value) = parameter.split_once('=').unwrap_or((parameter, ""));
                codec
                    .fmtp
                    .insert(name.trim().to_ascii_lowercase(), value.trim().to_owned());
            }
        } else if let Some(value) = line.strip_prefix("a=rtcp-fb:") {
            let (payload_type, feedback) = split_attribute(value, line_number, "rtcp-fb")?;
            let payload_type = parse_payload_type(payload_type, line_number, "rtcp-fb")?;
            let Some(codec) = media.codecs.get_mut(&payload_type) else {
                return Err(SdpError::UnknownPayloadType {
                    line: line_number,
                    attribute: "rtcp-fb",
                    payload_type,
                });
            };
            codec.rtcp_feedback.insert(feedback.to_owned());
        } else if let Some(value) = line.strip_prefix("a=extmap:") {
            let (_, uri) = split_attribute(value, line_number, "extmap")?;
            let Some(uri) = uri.split_whitespace().next() else {
                return Err(SdpError::MalformedAttribute {
                    line: line_number,
                    attribute: "extmap",
                });
            };
            media.extensions.insert(uri.to_owned());
        } else if matches!(line, "a=rtcp-mux" | "a=rtcp-rsize") {
            media
                .attributes
                .insert(line.trim_start_matches("a=").to_owned());
        } else if let Some(value) = line.strip_prefix("a=sctp-port:") {
            media.sctp_port = value.parse().ok();
            if media.sctp_port.is_none() {
                return Err(SdpError::MalformedAttribute {
                    line: line_number,
                    attribute: "sctp-port",
                });
            }
        } else if let Some(value) = line.strip_prefix("a=max-message-size:") {
            media.max_message_size = value.parse().ok();
            if media.max_message_size.is_none() {
                return Err(SdpError::MalformedAttribute {
                    line: line_number,
                    attribute: "max-message-size",
                });
            }
        }
    }

    if signature.media.is_empty() {
        return Err(SdpError::NoMedia);
    }

    Ok(signature)
}

fn parse_direction(line: &str) -> Option<Direction> {
    match line {
        "a=sendrecv" => Some(Direction::SendRecv),
        "a=sendonly" => Some(Direction::SendOnly),
        "a=recvonly" => Some(Direction::RecvOnly),
        "a=inactive" => Some(Direction::Inactive),
        _ => None,
    }
}

fn split_attribute<'a>(
    value: &'a str,
    line: usize,
    attribute: &'static str,
) -> Result<(&'a str, &'a str), SdpError> {
    value
        .split_once(char::is_whitespace)
        .ok_or(SdpError::MalformedAttribute { line, attribute })
}

fn parse_payload_type(value: &str, line: usize, attribute: &'static str) -> Result<u16, SdpError> {
    value
        .parse()
        .map_err(|_| SdpError::MalformedAttribute { line, attribute })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_inbound_frame_of_an_unknown_type_is_named_and_not_an_error() {
        assert_eq!(
            decode_inbound(r#"{"type":"some_future_message"}"#).unwrap(),
            InboundFrame::Unknown("some_future_message".into())
        );
    }

    /// Host-supplied strings reach the log: an unknown type's name and a `transport_failed`
    /// `reason` keep no raw control character that could forge a log line or drive a terminal.
    #[test]
    fn host_strings_bound_for_the_log_are_escaped() {
        assert_eq!(
            decode_inbound(r#"{"type":"x\nphoton-gstreamer: forged\u001b[2J"}"#).unwrap(),
            InboundFrame::Unknown(r"x\nphoton-gstreamer: forged\u{1b}[2J".into())
        );
        assert_eq!(
            decode_inbound(r#"{"type":"transport_failed","reason":"ice\r\nfailed\u0007"}"#)
                .unwrap(),
            InboundFrame::Known(SignalingFrame::TransportFailed {
                pc: None,
                reason: Some(r"ice\r\nfailed\u{7}".into()),
            })
        );
    }

    /// Amendment 111: `transport_failed` is a known type. `pc` absent means video; `reason` is
    /// kept as sent (any string), and one that is missing or not a string reads as absent.
    #[test]
    fn transport_failed_decodes_with_its_pc_and_any_reason() {
        let decode = |text: &str| match decode_inbound(text).unwrap() {
            InboundFrame::Known(frame) => frame,
            other => panic!("{other:?}"),
        };
        let frame = decode(r#"{"type":"transport_failed","pc":"audio","reason":"ice_failed"}"#);
        assert_eq!(
            frame,
            SignalingFrame::TransportFailed {
                pc: Some(PeerConnectionId::Audio),
                reason: Some("ice_failed".into()),
            }
        );
        assert_eq!(frame.peer(), PeerConnectionId::Audio);
        let frame = decode(r#"{"type":"transport_failed"}"#);
        assert_eq!(
            frame,
            SignalingFrame::TransportFailed {
                pc: None,
                reason: None
            }
        );
        assert_eq!(frame.peer(), PeerConnectionId::Video);
        assert_eq!(
            decode(r#"{"type":"transport_failed","reason":"dtls_closed"}"#),
            SignalingFrame::TransportFailed {
                pc: None,
                reason: Some("dtls_closed".into())
            }
        );
        assert_eq!(
            decode(r#"{"type":"transport_failed","reason":7}"#),
            SignalingFrame::TransportFailed {
                pc: None,
                reason: None
            }
        );
    }

    /// Amendment 111: `offer_seq` on an offer decodes, and an answer echoes it on the wire. A
    /// value that is not a positive integer reads as absent instead of failing the frame.
    #[test]
    fn offer_seq_round_trips_and_a_bad_value_reads_as_absent() {
        let frame = decode_inbound(r#"{"type":"offer","pc":"video","offer_seq":7,"sdp":"v=0"}"#);
        assert_eq!(
            frame.unwrap(),
            InboundFrame::Known(SignalingFrame::Offer {
                sdp: "v=0".into(),
                pc: Some(PeerConnectionId::Video),
                offer_seq: Some(7),
            })
        );
        for bad in ["0", "-3", "1.5", "\"7\"", "null"] {
            let text = format!(r#"{{"type":"offer","offer_seq":{bad},"sdp":"v=0"}}"#);
            assert_eq!(
                decode_inbound(&text).unwrap(),
                InboundFrame::Known(SignalingFrame::Offer {
                    sdp: "v=0".into(),
                    pc: None,
                    offer_seq: None,
                }),
                "{bad}"
            );
        }
        let answer = SignalingFrame::Answer {
            sdp: "v=0".into(),
            pc: Some(PeerConnectionId::Video),
            offer_seq: Some(7),
            accepts: None,
        };
        let text = serde_json::to_string(&answer).unwrap();
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&text).unwrap(),
            serde_json::json!({"type":"answer","pc":"video","offer_seq":7,"sdp":"v=0"})
        );
        assert_eq!(
            serde_json::from_str::<SignalingFrame>(&text).unwrap(),
            answer
        );
    }

    /// An answer to an offer without `offer_seq` is byte-for-byte what it was before amendment
    /// 111: no `offer_seq` key at all.
    #[test]
    fn an_answer_without_offer_seq_serializes_as_before() {
        let text = serde_json::to_string(&SignalingFrame::Answer {
            sdp: "v=0".into(),
            pc: Some(PeerConnectionId::Video),
            offer_seq: None,
            accepts: None,
        })
        .unwrap();
        assert_eq!(text, r#"{"type":"answer","sdp":"v=0","pc":"video"}"#);
    }

    /// Amendment 111's erratum: `accepts` sits beside `pc`, `offer_seq` and `sdp`, and an
    /// answer's list round-trips.
    #[test]
    fn an_answer_carries_accepts_beside_its_other_fields() {
        let answer = SignalingFrame::Answer {
            sdp: "v=0".into(),
            pc: Some(PeerConnectionId::Video),
            offer_seq: Some(7),
            accepts: Some(vec!["transport_failed".into()]),
        };
        let text = serde_json::to_string(&answer).unwrap();
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&text).unwrap(),
            serde_json::json!({
                "type":"answer","pc":"video","offer_seq":7,"accepts":["transport_failed"],"sdp":"v=0"
            })
        );
        assert_eq!(
            serde_json::from_str::<SignalingFrame>(&text).unwrap(),
            answer
        );
    }

    #[test]
    fn a_known_inbound_frame_ignores_fields_it_does_not_know() {
        let frame = decode_inbound(r#"{"type":"offer","pc":"audio","future_field":7,"sdp":"v=0"}"#);
        assert_eq!(
            frame.unwrap(),
            InboundFrame::Known(SignalingFrame::Offer {
                sdp: "v=0".into(),
                pc: Some(PeerConnectionId::Audio),
                offer_seq: None,
            })
        );
        assert_eq!(
            decode_inbound(r#"{"type":"bye"}"#).unwrap(),
            InboundFrame::Known(SignalingFrame::Bye)
        );
    }

    #[test]
    fn a_malformed_inbound_frame_is_still_an_error() {
        assert!(decode_inbound("not json").is_err());
        assert!(decode_inbound(r#"{"sdp":"v=0"}"#).is_err());
        assert!(decode_inbound(r#"{"type":"offer"}"#).is_err());
    }

    const SDP_WITH_VOLATILE_VALUES: &str = "v=0\r\no=- 123 9 IN IP4 10.0.0.8\r\ns=-\r\nt=0 0\r\na=group:BUNDLE 0 1\r\nm=video 9 UDP/TLS/RTP/SAVPF 97 96\r\nc=IN IP4 10.0.0.8\r\na=mid:0\r\na=sendonly\r\na=ice-ufrag:secret-a\r\na=ice-pwd:secret-b\r\na=fingerprint:sha-256 AA:BB\r\na=candidate:11 1 UDP 1 10.0.0.8 5555 typ host\r\na=rtpmap:96 H264/90000\r\na=fmtp:96 packetization-mode=1;profile-level-id=42e02a;level-asymmetry-allowed=1\r\na=rtcp-fb:96 nack pli\r\na=rtcp-fb:96 transport-cc\r\na=rtpmap:97 rtx/90000\r\na=fmtp:97 apt=96;rtx-time=125\r\na=extmap:4 http://www.webrtc.org/experiments/rtp-hdrext/abs-capture-time\r\na=extmap:3 http://www.ietf.org/id/draft-holmer-rmcat-transport-wide-cc-extensions-01\r\na=rtcp-mux\r\nm=application 9 UDP/DTLS/SCTP webrtc-datachannel\r\na=mid:1\r\na=sctp-port:5000\r\na=max-message-size:262144\r\n";

    const SEMANTICALLY_EQUIVALENT_SDP: &str = "v=0\r\no=- 999 4 IN IP4 192.0.2.4\r\ns=different\r\nt=0 0\r\na=group:BUNDLE 0 1\r\nm=video 443 UDP/TLS/RTP/SAVPF 97 96\r\nc=IN IP4 192.0.2.4\r\na=mid:0\r\na=sendonly\r\na=ice-ufrag:other\r\na=ice-pwd:other\r\na=fingerprint:sha-256 CC:DD\r\na=candidate:77 1 TCP 2 192.0.2.4 9 typ host\r\na=rtpmap:97 RTX/90000\r\na=fmtp:97 rtx-time=125;apt=96\r\na=rtpmap:96 h264/90000\r\na=fmtp:96 level-asymmetry-allowed=1;profile-level-id=42e02a;packetization-mode=1\r\na=rtcp-fb:96 transport-cc\r\na=rtcp-fb:96 nack pli\r\na=extmap:12 http://www.ietf.org/id/draft-holmer-rmcat-transport-wide-cc-extensions-01\r\na=extmap:9 http://www.webrtc.org/experiments/rtp-hdrext/abs-capture-time\r\na=rtcp-mux\r\nm=application 5000 UDP/DTLS/SCTP webrtc-datachannel\r\na=mid:1\r\na=sctp-port:5000\r\na=max-message-size:262144\r\n";

    const FP: &str = "14:B7:E6:80:0F:8B:9F:14:3A:AF:9C:1C:F9:F1:A2:F1:6E:1E:AF:74:99:0D:8A:6A:0A:1E:AA:0E:AA:0E:AA:0E";
    const VIDEO_ANSWER: &str =
        include_str!("../../fixtures/quasar-wire/git-0914984/sdp/video-h264-answer.sdp");
    const AUDIO_ANSWER: &str =
        include_str!("../../fixtures/quasar-wire/git-0914984/sdp/audio-mic-answer.sdp");

    /// The checked-in answers are semantic fixtures: they omit per-session DTLS credentials. Put a
    /// fingerprint after the `a=mid:` of the section at `index`, as webrtcbin does.
    fn with_fingerprint(sdp: &str, index: usize, line: &str) -> String {
        let mut section = None;
        let mut out = Vec::new();
        for l in sdp.lines() {
            out.push(l.to_owned());
            if l.starts_with("m=") {
                section = Some(section.map_or(0, |s| s + 1));
            }
            if l.starts_with("a=mid:") && section == Some(index) {
                out.push(line.to_owned());
            }
        }
        out.join("\r\n") + "\r\n"
    }

    #[test]
    fn real_video_and_audio_answers_pass_once_they_carry_a_fingerprint() {
        let line = format!("a=fingerprint:sha-256 {FP}");
        for answer in [VIDEO_ANSWER, AUDIO_ANSWER] {
            let sdp = with_fingerprint(answer, 0, &line);
            assert_eq!(require_answer_fingerprint(&sdp).as_deref(), Ok(FP));
        }
    }

    #[test]
    fn the_credential_free_fixture_answers_are_rejected_as_missing() {
        for answer in [VIDEO_ANSWER, AUDIO_ANSWER] {
            assert_eq!(
                require_answer_fingerprint(answer),
                Err(AnswerFingerprintError::Missing { mid: "0".into() })
            );
        }
    }

    #[test]
    fn a_fingerprint_only_in_a_later_section_does_not_count() {
        let line = format!("a=fingerprint:sha-256 {FP}");
        let sdp = with_fingerprint(VIDEO_ANSWER, 1, &line);
        assert_eq!(
            require_answer_fingerprint(&sdp),
            Err(AnswerFingerprintError::Missing { mid: "0".into() })
        );
    }

    #[test]
    fn malformed_fingerprints_are_each_named() {
        let cases = [
            (
                format!("a=fingerprint:sha-1 {}", &FP[..59]),
                "sha-1".to_string(),
            ),
            (format!("a=fingerprint:SHA-256 {FP}"), "SHA-256".to_string()),
        ];
        for (line, algorithm) in cases {
            assert_eq!(
                require_answer_fingerprint(&with_fingerprint(VIDEO_ANSWER, 0, &line)),
                Err(AnswerFingerprintError::WrongAlgorithm { algorithm })
            );
        }
        for value in [
            FP.to_lowercase(),
            FP.replace(':', ""),
            FP[..FP.len() - 3].to_owned(),
            format!("{FP}:00"),
            FP.replacen("14", "ZZ", 1),
            String::new(),
        ] {
            let line = format!("a=fingerprint:sha-256 {value}");
            assert!(
                matches!(
                    require_answer_fingerprint(&with_fingerprint(VIDEO_ANSWER, 0, &line)),
                    Err(AnswerFingerprintError::Malformed { .. })
                ),
                "{value:?} must be Malformed"
            );
        }
    }

    #[test]
    fn a_session_level_fingerprint_stands_in_when_the_section_has_none() {
        // Amendment 29: the host falls back to the first session-level line.
        let sdp = VIDEO_ANSWER.replacen(
            "t=0 0\n",
            &format!("t=0 0\na=fingerprint:sha-256 {FP}\n"),
            1,
        );
        assert!(sdp.contains("a=fingerprint:"), "fixture edit must apply");
        assert_eq!(require_answer_fingerprint(&sdp).as_deref(), Ok(FP));
        // …and it is held to the same format.
        let sdp = VIDEO_ANSWER.replacen(
            "t=0 0\n",
            &format!("t=0 0\na=fingerprint:sha-256 {}\n", FP.to_lowercase()),
            1,
        );
        assert!(matches!(
            require_answer_fingerprint(&sdp),
            Err(AnswerFingerprintError::Malformed { .. })
        ));
    }

    #[test]
    fn a_media_level_fingerprint_wins_over_a_session_level_one() {
        let line = format!("a=fingerprint:sha-256 {FP}");
        let sdp = with_fingerprint(VIDEO_ANSWER, 0, &line).replacen(
            "t=0 0\r\n",
            "t=0 0\r\na=fingerprint:sha-1 00\r\n",
            1,
        );
        assert!(
            sdp.contains("a=fingerprint:sha-1 00"),
            "fixture edit must apply"
        );
        assert_eq!(require_answer_fingerprint(&sdp).as_deref(), Ok(FP));
    }

    #[test]
    fn a_crlf_answer_with_only_a_session_level_fingerprint_passes() {
        let sdp = VIDEO_ANSWER
            .replacen(
                "t=0 0\n",
                &format!("t=0 0\na=fingerprint:sha-256 {FP}\n"),
                1,
            )
            .replace('\n', "\r\n");
        assert!(
            sdp.contains("\r\na=fingerprint:"),
            "fixture edit must apply"
        );
        assert_eq!(require_answer_fingerprint(&sdp).as_deref(), Ok(FP));
    }

    #[test]
    fn the_bundle_group_decides_which_section_is_first() {
        let line = format!("a=fingerprint:sha-256 {FP}");
        let sdp = with_fingerprint(VIDEO_ANSWER, 1, &line).replace("BUNDLE 0 1", "BUNDLE 1 0");
        assert_eq!(require_answer_fingerprint(&sdp).as_deref(), Ok(FP));
        let sdp = VIDEO_ANSWER.replace("BUNDLE 0 1", "BUNDLE 7 0");
        assert_eq!(
            require_answer_fingerprint(&sdp),
            Err(AnswerFingerprintError::BundleMidNotFound { mid: "7".into() })
        );
        assert_eq!(
            require_answer_fingerprint("v=0\r\ns=-\r\n"),
            Err(AnswerFingerprintError::NoMedia)
        );
    }

    #[test]
    fn volatile_values_and_unordered_semantics_normalize_identically() {
        assert_eq!(
            normalize_sdp(SDP_WITH_VOLATILE_VALUES).unwrap(),
            normalize_sdp(SEMANTICALLY_EQUIVALENT_SDP).unwrap()
        );
    }

    #[test]
    fn serialized_projection_contains_no_runtime_secrets() {
        let json =
            serde_json::to_string(&normalize_sdp(SDP_WITH_VOLATILE_VALUES).unwrap()).unwrap();
        for forbidden in [
            "secret-a",
            "secret-b",
            "AA:BB",
            "10.0.0.8",
            "candidate",
            "5555",
            "123",
        ] {
            assert!(
                !json.contains(forbidden),
                "projection leaked {forbidden}: {json}"
            );
        }
    }

    #[test]
    fn bundle_tag_and_payload_preference_order_are_preserved() {
        let reordered_bundle =
            SDP_WITH_VOLATILE_VALUES.replace("a=group:BUNDLE 0 1", "a=group:BUNDLE 1 0");
        assert_ne!(
            normalize_sdp(SDP_WITH_VOLATILE_VALUES).unwrap(),
            normalize_sdp(&reordered_bundle).unwrap()
        );

        let reordered_payloads = SDP_WITH_VOLATILE_VALUES.replace("SAVPF 97 96", "SAVPF 96 97");
        assert_ne!(
            normalize_sdp(SDP_WITH_VOLATILE_VALUES).unwrap(),
            normalize_sdp(&reordered_payloads).unwrap()
        );
    }

    #[test]
    fn session_direction_is_inherited_and_media_direction_overrides_it() {
        let inherited =
            "v=0\r\na=recvonly\r\nm=audio 9 UDP/TLS/RTP/SAVPF 111\r\na=rtpmap:111 OPUS/48000/2\r\n";
        assert_eq!(
            normalize_sdp(inherited).unwrap().media[0].direction,
            Some(Direction::RecvOnly)
        );

        let overridden = inherited.replace("a=rtpmap", "a=sendonly\r\na=rtpmap");
        assert_eq!(
            normalize_sdp(&overridden).unwrap().media[0].direction,
            Some(Direction::SendOnly)
        );
    }

    #[test]
    fn implicit_direction_normalizes_to_explicit_sendrecv() {
        let implicit = "v=0\r\nm=audio 9 UDP/TLS/RTP/SAVPF 111\r\na=rtpmap:111 OPUS/48000/2\r\n";
        let explicit = implicit.replace("a=rtpmap", "a=sendrecv\r\na=rtpmap");
        assert_eq!(
            normalize_sdp(implicit).unwrap(),
            normalize_sdp(&explicit).unwrap()
        );
    }

    #[test]
    fn an_error_frame_carries_its_optional_code_and_pc() {
        // Amendment 42: a host `error` may carry `code` and `pc`.
        let frame: SignalingFrame = serde_json::from_str(
            r#"{"type":"error","pc":"audio","code":"takeover_abandoned","message":"no"}"#,
        )
        .unwrap();
        assert_eq!(
            frame,
            SignalingFrame::Error {
                message: "no".into(),
                code: Some(SignalingErrorCode::TakeoverAbandoned),
                pc: Some(PeerConnectionId::Audio),
            }
        );

        // Amendment 54: `taken_over` comes with no `pc`.
        let frame: SignalingFrame =
            serde_json::from_str(r#"{"type":"error","code":"taken_over","message":"x"}"#).unwrap();
        assert_eq!(
            frame,
            SignalingFrame::Error {
                message: "x".into(),
                code: Some(SignalingErrorCode::TakenOver),
                pc: None,
            }
        );

        // The pre-amendment shape still decodes, and re-encodes without the new keys.
        let frame: SignalingFrame =
            serde_json::from_str(r#"{"type":"error","message":"plain"}"#).unwrap();
        assert_eq!(
            frame,
            SignalingFrame::Error {
                message: "plain".into(),
                code: None,
                pc: None,
            }
        );
        assert_eq!(
            serde_json::to_value(&frame).unwrap(),
            serde_json::json!({"type": "error", "message": "plain"})
        );
    }

    #[test]
    fn a_rejected_or_inactive_section_declines_media() {
        let answer = |port: &str, direction: &str| {
            normalize_sdp(&format!(
                "v=0\r\nm=video {port} UDP/TLS/RTP/SAVPF 96\r\na=mid:0\r\n{direction}a=rtpmap:96 H264/90000\r\n"
            ))
            .unwrap()
            .media[0]
                .clone()
        };
        assert!(answer("0", "a=recvonly\r\n").declines_media(), "port 0");
        assert!(answer("9", "a=inactive\r\n").declines_media(), "a=inactive");
        assert!(!answer("9", "a=recvonly\r\n").declines_media());
        assert!(
            !answer("0", "a=bundle-only\r\na=recvonly\r\n").declines_media(),
            "port 0 with a=bundle-only rides the BUNDLE transport"
        );
        // `rejected: false` stays out of the serialized form, so goldens are unchanged.
        let accepted = serde_json::to_value(answer("9", "a=recvonly\r\n")).unwrap();
        assert!(accepted.get("rejected").is_none());
    }

    #[test]
    fn an_error_frame_is_attributed_to_its_pc_and_absent_means_video() {
        let error = |pc| SignalingFrame::Error {
            message: "m".into(),
            code: Some(SignalingErrorCode::TakeoverAbandoned),
            pc,
        };
        assert_eq!(
            error(Some(PeerConnectionId::Audio)).peer(),
            PeerConnectionId::Audio
        );
        assert_eq!(
            error(Some(PeerConnectionId::Video)).peer(),
            PeerConnectionId::Video
        );
        assert_eq!(error(None).peer(), PeerConnectionId::Video);
        assert_eq!(SignalingFrame::Bye.peer(), PeerConnectionId::Video);
        assert_eq!(
            SignalingFrame::RestartIce {
                pc: Some(PeerConnectionId::Audio)
            }
            .peer(),
            PeerConnectionId::Audio
        );
    }

    #[test]
    fn every_documented_error_code_round_trips_and_an_unknown_one_is_kept_verbatim() {
        for (wire, code) in [
            ("taken_over", SignalingErrorCode::TakenOver),
            ("takeover_abandoned", SignalingErrorCode::TakeoverAbandoned),
            (
                "takeover_rate_limited",
                SignalingErrorCode::TakeoverRateLimited,
            ),
        ] {
            assert_eq!(SignalingErrorCode::from(wire.to_string()), code);
            assert_eq!(code.as_str(), wire);
            assert_eq!(serde_json::to_value(&code).unwrap(), wire);
        }

        // `code` is an open string (amendment 42): a value this build does not know is kept, not
        // refused, so the frame still decodes and the code still reaches a log.
        let frame: SignalingFrame =
            serde_json::from_str(r#"{"type":"error","code":"some_future_code","message":"m"}"#)
                .unwrap();
        let SignalingFrame::Error { code, .. } = &frame else {
            panic!("not an error frame: {frame:?}");
        };
        assert_eq!(
            code,
            &Some(SignalingErrorCode::Other("some_future_code".into()))
        );
        assert_eq!(
            serde_json::to_value(&frame).unwrap(),
            serde_json::json!({"type": "error", "code": "some_future_code", "message": "m"})
        );
    }
}
