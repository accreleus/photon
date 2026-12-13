//! Signaling answerer state driver — the `signaling.md` WebRTC handshake, sequenced.
//!
//! In `signaling.md` the **host is the offerer** and the **client answers** (trickle ICE,
//! both directions). This module is a **transport-agnostic state machine** that sequences that
//! handshake: it consumes inbound [`crate::wire::SignalingFrame`]s (from the WebSocket) and local
//! [`LocalEvent`]s (from the WebRTC engine), and emits an ordered list of [`SignalingAction`]s
//! the caller performs (drive the peer connection, send a WS frame, close the socket).
//!
//! There is **one** wire type, [`crate::wire::SignalingFrame`], and it carries `pc`. A signaling
//! type without `pc` cannot express an audio `answer` or audio `ice` at all — absent `pc` means
//! *video* to the server — so audio and microphone negotiation were unrepresentable through the
//! old `SignalingMessage` (POL-03). Every outbound [`SignalingAction`] therefore names its
//! [`PeerConnectionId`].
//!
//! It deliberately contains **no WebRTC engine and no I/O**. The real `PeerConnection`/
//! `webrtcbin` wiring and WebSocket live in the media engine (`media_gstreamer`); here we only
//! decide *what to do next*, which keeps the handshake fully unit-testable. Porting note: this
//! captures the *control flow* of the spike's `run_answerer` loop
//! (`spike/native-client/src/main.rs`), engine-agnostically.
//!
//! ## Handshake (`signaling.md`)
//! ```text
//! host -> client : offer{sdp}        => SetRemoteDescription, CreateAnswer
//! client         : (engine) answer   => SendAnswer{sdp}, SetLocalDescription
//! host <-> client: ice (trickle)     => AddRemoteIce / SendLocalIce
//! host -> client : bye               => Close{1000}
//! either         : error             => Close{...}
//! ```
//!
//! ## Repeat offers are legal, and a newer one supersedes (POL-02, amendment 27)
//! The host can send more than one `offer` for a `pc` (`signaling.md` amendment 27): one for each
//! `restart_ice`, from the transport that `pc` already has, and one more, unasked for, when it
//! replaces that transport for a new peer (a takeover, or this client after rebuilding its peer
//! connections). A driver that treated any second offer as a contract violation hung up on every
//! ICE restart, which is why [`SignalingDriver`] tracks per-PC *negotiation* state instead. Every
//! offer is applied to the peer connection the client already has, one at a time. An offer that
//! arrives while the answer to the previous one is still being produced supersedes it: the driver
//! bumps its offer epoch, and the answer to the superseded offer is dropped rather than sent.
//! `core/tests/repeated_offers.rs` replays the amendment's transcripts through this driver.
//!
//! What P2-02 does forbid is renegotiating for an **app swap** — that keeps the same
//! PeerConnection and sends no offer at all.

use crate::wire::{SignalingErrorCode, SignalingFrame};
use serde::{Deserialize, Serialize};

/// Build the one-shot authenticated signaling WebSocket URL without permitting credentials to be
/// smuggled in the endpoint supplied by a shell or harness.
///
/// Not feature-gated: this is the crate's only token-handling helper, and gating it behind the
/// macOS media features kept it out of the default build and out of every policy test (POL-30).
pub fn authenticated_websocket_url(endpoint: &str, token: &str) -> Result<String, String> {
    if token.is_empty() {
        return Err("signaling token is empty".into());
    }
    let mut url = url::Url::parse(endpoint).map_err(|_| "signaling endpoint is not a URL")?;
    if url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
        || url
            .query_pairs()
            .any(|(name, _)| name.eq_ignore_ascii_case("token"))
    {
        return Err("signaling endpoint contains disallowed credentials or fragments".into());
    }
    if url.scheme() != "ws" && url.scheme() != "wss" {
        return Err("signaling endpoint must use ws or wss".into());
    }
    url.query_pairs_mut().append_pair("token", token);
    Ok(url.into())
}

/// Which PeerConnection a signaling frame belongs to (`signaling.md` #304, separate audio/video
/// PeerConnections).
///
/// The `pc` field on `offer`/`answer`/`ice` is **optional**: absent (or `"video"`) means the
/// **video** PeerConnection — the one that also carries the input DataChannel — which is the
/// pre-amendment, backwards-compatible default. `"audio"` means the audio-only PeerConnection.
///
/// Modelling this as a routing concern is deliberate: the SDP-level handshake is *identical* for both PCs, so
/// the same [`SignalingDriver`] answerer FSM drives each one — the caller runs **one driver per
/// PeerConnection** and routes each inbound frame by its `pc`. This is why an audio offer no
/// longer trips the video driver's single-offer guard: they are separate drivers.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default, Serialize, Deserialize,
)]
#[serde(rename_all = "lowercase")]
pub enum PeerConnectionId {
    /// The video PeerConnection: video track + input DataChannel. The default when `pc` is absent.
    #[default]
    Video,
    /// The audio-only PeerConnection (`pc:"audio"`).
    Audio,
}

impl PeerConnectionId {
    /// The wire value for the `pc` field (`"video"` / `"audio"`).
    pub fn as_str(self) -> &'static str {
        match self {
            PeerConnectionId::Video => "video",
            PeerConnectionId::Audio => "audio",
        }
    }

    /// `true` for the default (video) PC — used to omit `pc` on outbound video frames so the
    /// wire stays byte-identical to the pre-#304 shape an old host expects.
    pub fn is_video(self) -> bool {
        matches!(self, PeerConnectionId::Video)
    }
}

/// Route a raw signaling frame to its target PeerConnection by its optional `pc` field
/// (`signaling.md` #304). `None` (field absent), `Some("video")`, and any unrecognized value all
/// map to [`PeerConnectionId::Video`] — the backwards-compatible default; only `Some("audio")`
/// selects the audio PC. Kept JSON-free (the caller extracts the `pc` string) so the pure layer
/// takes no serde-value dependency on the transport's frame representation.
pub fn peer_connection_of(pc_field: Option<&str>) -> PeerConnectionId {
    match pc_field {
        Some("audio") => PeerConnectionId::Audio,
        _ => PeerConnectionId::Video,
    }
}

/// An ICE candidate, mirroring the `signaling.md` `candidate` object verbatim.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct IceCandidate {
    /// The SDP candidate line.
    pub candidate: String,
    /// Media stream identification tag.
    #[serde(rename = "sdpMid", skip_serializing_if = "Option::is_none", default)]
    pub sdp_mid: Option<String>,
    /// Media line index.
    #[serde(
        rename = "sdpMLineIndex",
        skip_serializing_if = "Option::is_none",
        default
    )]
    pub sdp_mline_index: Option<u32>,
}

/// A local event from the WebRTC engine that the driver must react to.
#[derive(Debug, Clone, PartialEq)]
pub enum LocalEvent {
    /// The engine produced our answer SDP (after `CreateAnswer` completed).
    AnswerCreated {
        /// The answer SDP to send to the host.
        sdp: String,
        /// The offer epoch this answer was created for, copied from the
        /// [`SignalingAction::CreateAnswer`] that asked for it.
        ///
        /// The engine cannot know whether the offer it is answering is still the current one — a
        /// re-offer may have superseded it while `create-answer` was in flight, and the engine's
        /// own latest-wins deferral means some offers never reach `create-answer` at all. Carrying
        /// the epoch back is what lets the driver decide, without counting anything.
        epoch: u64,
    },
    /// The engine gathered a local ICE candidate to trickle to the host.
    LocalIce {
        /// The local candidate.
        candidate: IceCandidate,
    },
}

/// A WebSocket close code the driver decides to close with, or observes from the control plane.
///
/// The 4xxx range is the control-plane → client application codes from `signaling.md`; `1000` is
/// the normal end. Everything else — most importantly `1006`, the abnormal closure a real network
/// drop produces, but also `1001` and `1011` — is [`CloseCode::Abnormal`]. Folding those into
/// "normal" made a dropped socket indistinguishable from a graceful `bye`, so a disconnect looked
/// like the user ending the session (POL-16).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloseCode {
    /// `1000` — normal closure (e.g. after `bye`). The *only* graceful code.
    Normal,
    /// `4401` — token invalid / expired / already used.
    TokenInvalid,
    /// `4404` — session not found or terminal.
    SessionNotFound,
    /// `4409` — session not yet assigned to a host (retry shortly).
    SessionNotAssigned,
    /// `4410` — another client attached and displaced this one. Terminal; never reconnect.
    TakenOver,
    /// `4500` — relay to the node agent unavailable (host offline).
    RelayUnavailable,
    /// `4400` — the client/driver detected a protocol violation (e.g. an offer arriving while a
    /// previous offer is still unanswered).
    ///
    /// Not in the `signaling.md` close-code table — those are all server-originated. This is the
    /// driver's own application code for a client-side abort, and it is documented here because
    /// nothing on the wire declares it (POL-31). The server treats an unknown 4xxx as an ordinary
    /// client close.
    ProtocolError,
    /// Any other code: `1006` (abnormal closure — the common real-world network drop), `1001`
    /// (going away), `1011` (internal error), or an unmodelled 4xxx. Carries the raw code so
    /// policy can log or branch on it without this enum having to enumerate the whole space.
    Abnormal(u16),
}

impl CloseCode {
    /// The numeric WebSocket close code.
    pub fn as_u16(self) -> u16 {
        match self {
            CloseCode::Normal => 1000,
            CloseCode::ProtocolError => 4400,
            CloseCode::TokenInvalid => 4401,
            CloseCode::SessionNotFound => 4404,
            CloseCode::SessionNotAssigned => 4409,
            CloseCode::TakenOver => 4410,
            CloseCode::RelayUnavailable => 4500,
            CloseCode::Abnormal(code) => code,
        }
    }

    /// The code a **client** puts on the wire when the driver closes with `self`.
    ///
    /// [`CloseCode::TakenOver`] is the one the driver closes with that a client may not send:
    /// `4410` is a control-plane → client code. The client closes its side with `1000`, while the
    /// engine still reports the close to policy as `4410` (see [`Self::as_u16`]), so a lost
    /// `taken_over` report can never turn that `1000` into a graceful end that deletes the new
    /// owner's session.
    pub fn client_wire_code(self) -> u16 {
        match self {
            CloseCode::TakenOver => 1000,
            other => other.as_u16(),
        }
    }

    /// Map a numeric WebSocket close code to a [`CloseCode`]. Only `1000` is [`CloseCode::Normal`].
    pub fn from_u16(code: u16) -> Self {
        match code {
            1000 => CloseCode::Normal,
            4400 => CloseCode::ProtocolError,
            4401 => CloseCode::TokenInvalid,
            4404 => CloseCode::SessionNotFound,
            4409 => CloseCode::SessionNotAssigned,
            4410 => CloseCode::TakenOver,
            4500 => CloseCode::RelayUnavailable,
            other => CloseCode::Abnormal(other),
        }
    }

    /// `true` only for a close that means "this session ended on purpose". Everything else — a
    /// dropped socket included — needs recovery or a terminal classification by policy.
    pub fn is_graceful(self) -> bool {
        matches!(self, CloseCode::Normal)
    }
}

/// An action the caller must perform, emitted by the driver in order.
///
/// Every action that puts a frame on the wire names its [`PeerConnectionId`], so a caller cannot
/// accidentally send an audio answer that the server reads as a video one.
#[derive(Debug, Clone, PartialEq)]
pub enum SignalingAction {
    /// Apply the host's offer SDP as the remote description on the peer connection.
    SetRemoteDescription {
        /// The offer SDP.
        sdp: String,
    },
    /// Ask the engine to create an answer; it will report back via [`LocalEvent::AnswerCreated`],
    /// quoting `epoch` so the driver can tell an answer to *this* offer from one to an offer that
    /// has since been superseded.
    CreateAnswer {
        /// The offer epoch this answer will belong to.
        epoch: u64,
    },
    /// Apply our answer SDP as the local description.
    SetLocalDescription {
        /// The answer SDP.
        sdp: String,
    },
    /// Send our answer to the host over the WebSocket.
    SendAnswer {
        /// The answer SDP.
        sdp: String,
        /// Which PeerConnection the answer belongs to.
        pc: PeerConnectionId,
    },
    /// Add a remote ICE candidate to the peer connection.
    AddRemoteIce {
        /// The remote candidate.
        candidate: IceCandidate,
    },
    /// Send a local ICE candidate to the host.
    SendLocalIce {
        /// The local candidate.
        candidate: IceCandidate,
        /// Which PeerConnection the candidate belongs to.
        pc: PeerConnectionId,
    },
    /// Ask the host to redo ICE for this PeerConnection (`{"type":"restart_ice","pc":…}`). The
    /// host is the offerer, so it responds with a fresh `offer` on the same PC.
    SendRestartIce {
        /// Which PeerConnection to restart.
        pc: PeerConnectionId,
    },
    /// Surface an in-band `{"type":"error","message":…}` from the host.
    ///
    /// Emitted *before* any close so the caller can attribute the disconnect. The message used to
    /// be dropped on the floor behind a comment claiming it was "for logging" (POL-17).
    ReportError {
        /// The host's diagnostic message. For a person, not part of any rule (amendment 42).
        message: String,
        /// The frame's `code`, when it had one (amendments 42 and 54). Policy decides what each
        /// one means; the driver only decides what it does to the socket.
        code: Option<SignalingErrorCode>,
        /// The PeerConnection the error is about: the frame's `pc`, absent meaning video.
        pc: PeerConnectionId,
    },
    /// Close the WebSocket with the given code.
    Close {
        /// The close code.
        code: CloseCode,
    },
}

/// Per-PeerConnection negotiation state, mirroring the control plane's `negotiation.go`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Negotiation {
    /// No offer outstanding — an inbound offer is legal. This is both the initial state and the
    /// state after every answer goes out, which is what makes ICE restart and reattach work.
    Idle,
    /// An offer has been applied and its answer has not been sent yet.
    Outstanding,
    /// Handshake torn down (bye / error / protocol violation / ws close). Terminal.
    Closed,
}

/// The transport-agnostic `signaling.md` answerer state machine.
///
/// Feed it inbound [`SignalingFrame`]s and [`LocalEvent`]s; perform the [`SignalingAction`]s it
/// returns. Run **one driver per PeerConnection** and route inbound frames with
/// [`peer_connection_of`].
#[derive(Debug)]
pub struct SignalingDriver {
    negotiation: Negotiation,
    /// Which offer the driver is currently expecting an answer for.
    ///
    /// Bumped for every offer admitted, superseding or not, and quoted on the
    /// [`SignalingAction::CreateAnswer`] that follows. An [`LocalEvent::AnswerCreated`] whose epoch
    /// is not the current one answers an offer that has been replaced, and is dropped.
    ///
    /// **Why an epoch and not a count of superseded offers.** Counting assumes every superseded
    /// offer eventually produces an answer to discard. It does not: the engine applies offers
    /// latest-wins, so an offer that is itself superseded while queued never reaches
    /// `create-answer` and never produces one. The count then never returns to zero and suppresses
    /// every later answer — including the recovery ladder's — which is the stall this whole change
    /// exists to remove, reintroduced one layer down. An epoch has no residue: it is a comparison,
    /// not a budget.
    offer_epoch: u64,
    /// Which PeerConnection this driver answers for (`signaling.md` #304). It tags every outbound
    /// action, so a caller never has to re-derive it.
    pc: PeerConnectionId,
}

impl Default for SignalingDriver {
    fn default() -> Self {
        Self::new()
    }
}

impl SignalingDriver {
    /// Create a fresh driver awaiting the host's offer on the **video** PeerConnection (the
    /// default, back-compatible single-PC case).
    pub fn new() -> Self {
        Self::for_pc(PeerConnectionId::Video)
    }

    /// Create a fresh driver for a specific PeerConnection ([`PeerConnectionId::Audio`] for the
    /// #304 separate-audio-PC path).
    pub fn for_pc(pc: PeerConnectionId) -> Self {
        SignalingDriver {
            negotiation: Negotiation::Idle,
            offer_epoch: 0,
            pc,
        }
    }

    /// Replace a driver mid-session while keeping its offer epoch.
    ///
    /// The ICE-recovery ladder swaps in a new driver for each restart attempt, but the engine's
    /// side of the exchange — the in-flight claim, the deferred offer, and any `create-answer`
    /// promise still resolving — outlives that swap. A driver that restarted its epoch at 0 would
    /// hand the host's post-restart offer the same epoch a pre-restart promise is already carrying,
    /// and that stale answer would then be sent against a remote description it was never created
    /// for. The epoch has to be monotonic per PeerConnection for the life of the session, not per
    /// driver instance.
    ///
    /// Takes the epoch rather than the old driver so the caller cannot accidentally carry over the
    /// negotiation state too: a replacement must always start with no offer outstanding, which is
    /// what lets the restart's own offer be accepted.
    pub fn for_pc_continuing(pc: PeerConnectionId, offer_epoch: u64) -> Self {
        SignalingDriver {
            negotiation: Negotiation::Idle,
            offer_epoch,
            pc,
        }
    }

    /// The offer epoch reached so far, for seeding a replacement via [`Self::for_pc_continuing`].
    pub fn offer_epoch(&self) -> u64 {
        self.offer_epoch
    }

    /// The PeerConnection this driver answers for.
    pub fn pc(&self) -> PeerConnectionId {
        self.pc
    }

    /// `true` once the handshake has terminated (bye / error / close / protocol violation).
    pub fn is_closed(&self) -> bool {
        self.negotiation == Negotiation::Closed
    }

    /// `true` while an applied offer is still waiting for its answer. A second offer in this
    /// window is the one genuine renegotiation violation.
    pub fn offer_outstanding(&self) -> bool {
        self.negotiation == Negotiation::Outstanding
    }

    /// Drive on an inbound `signaling.md` frame; returns the actions to perform.
    pub fn on_frame(&mut self, frame: SignalingFrame) -> Vec<SignalingAction> {
        if self.is_closed() {
            return Vec::new();
        }
        match frame {
            SignalingFrame::Offer { sdp, .. } => self.on_offer(sdp),
            SignalingFrame::Ice { candidate, .. } => {
                // A candidate before the offer is out of order but harmless to queue for the
                // engine; we still forward it. (WebRTC engines commonly tolerate early candidates
                // once the remote description lands.)
                vec![SignalingAction::AddRemoteIce { candidate }]
            }
            SignalingFrame::Bye => {
                self.negotiation = Negotiation::Closed;
                vec![SignalingAction::Close {
                    code: CloseCode::Normal,
                }]
            }
            SignalingFrame::Error { message, code, pc } => {
                let report = SignalingAction::ReportError {
                    message,
                    code: code.clone(),
                    // `pc` absent means `"video"` (amendment 42), whichever driver it reached.
                    pc: pc.unwrap_or_default(),
                };
                match code {
                    // Amendment 42: the host tells a client whose answer it refused why it gets
                    // no media on that `pc`. "Nothing else changes: the session keeps running,
                    // the WebSocket stays open." Closing here would turn a refusal policy can act
                    // on into a socket loss it would recover from blindly.
                    Some(
                        SignalingErrorCode::TakeoverAbandoned
                        | SignalingErrorCode::TakeoverRateLimited,
                    ) => vec![report],
                    // Amendment 54: "The client treats it as `4410`". The control plane closes
                    // with `4410` after relaying the frame. The driver closes as `TakenOver`,
                    // never the `1011` below that policy would recover from. On the wire that is
                    // a plain `1000` ([`CloseCode::client_wire_code`]), because a client may not
                    // send `4410`; policy is still told `4410`.
                    Some(SignalingErrorCode::TakenOver) => {
                        self.negotiation = Negotiation::Closed;
                        vec![
                            report,
                            SignalingAction::Close {
                                code: CloseCode::TakenOver,
                            },
                        ]
                    }
                    // No code, or one this build does not know: "as before". A host-side abort.
                    // Surface the diagnostic, then close with `1011` (internal error) rather
                    // than `1000`: this is not a graceful end, and conflating the two makes a
                    // host failure look like the user pressing stop.
                    None | Some(SignalingErrorCode::Other(_)) => {
                        self.negotiation = Negotiation::Closed;
                        vec![
                            report,
                            SignalingAction::Close {
                                code: CloseCode::Abnormal(1011),
                            },
                        ]
                    }
                }
            }
            // Amendment 111: the host's transport for this `pc` failed. Nothing in the offer/answer
            // exchange changes; what to do about the peer connection (amendment 110: new peer
            // connections, no more `restart_ice`) is the engine's and policy's.
            SignalingFrame::TransportFailed { .. } => Vec::new(),
            // We are the answerer; both of these are client → host frames. Receiving one back is
            // nonsensical for this role.
            SignalingFrame::Answer { .. } | SignalingFrame::RestartIce { .. } => {
                self.protocol_violation()
            }
        }
    }

    /// Drive on a local engine event; returns the actions to perform.
    pub fn on_local_event(&mut self, ev: LocalEvent) -> Vec<SignalingAction> {
        if self.is_closed() {
            return Vec::new();
        }
        match ev {
            // An answer to an offer that has since been superseded. It describes a remote
            // description that no longer exists, and applying it locally would wedge the
            // PeerConnection. The answer to the offer that replaced it is still to come — or, if
            // that one was superseded too, the answer to whichever offer is current.
            LocalEvent::AnswerCreated { epoch, .. } if epoch != self.offer_epoch => Vec::new(),
            LocalEvent::AnswerCreated { sdp, .. } if self.offer_outstanding() => {
                // The offer is answered, so the host may legally offer again (ICE restart,
                // reattach) from here.
                self.negotiation = Negotiation::Idle;
                vec![
                    SignalingAction::SetLocalDescription { sdp: sdp.clone() },
                    SignalingAction::SendAnswer { sdp, pc: self.pc },
                ]
            }
            // An answer with no offer outstanding is **stale**: the engine's `create-answer`
            // promise resolved after we asked for an ICE restart, so this SDP answers an offer
            // the host has already replaced. Sending it would apply a local description derived
            // from the wrong remote one and wedge the PeerConnection. Drop it and wait for the
            // answer to the post-restart offer.
            LocalEvent::AnswerCreated { .. } => Vec::new(),
            LocalEvent::LocalIce { candidate } => {
                vec![SignalingAction::SendLocalIce {
                    candidate,
                    pc: self.pc,
                }]
            }
        }
    }

    /// Ask the host to redo ICE for this PeerConnection.
    ///
    /// The host answers with a fresh `offer`, which this driver accepts because no offer is
    /// outstanding. Returns nothing in the two cases where a restart cannot be honoured: once the
    /// driver is closed (a restart cannot revive a torn-down socket), and while an offer is still
    /// unanswered — asking for a new offer with one already in flight is the very race the
    /// outstanding-offer guard exists to prevent, and the answer to the old offer would arrive
    /// against the new one.
    pub fn request_restart_ice(&mut self) -> Vec<SignalingAction> {
        if self.is_closed() || self.offer_outstanding() {
            return Vec::new();
        }
        vec![SignalingAction::SendRestartIce { pc: self.pc }]
    }

    /// Map a control-plane WebSocket close into a [`CloseCode`] and terminate the driver.
    /// The caller uses the returned code to classify the session outcome (e.g. `4404` →
    /// session terminal, `4500` → host offline → failover/re-launch, `1006` → dropped, recover).
    pub fn on_ws_close(&mut self, code: u16) -> CloseCode {
        self.negotiation = Negotiation::Closed;
        CloseCode::from_u16(code)
    }

    fn on_offer(&mut self, sdp: String) -> Vec<SignalingAction> {
        match self.negotiation {
            Negotiation::Idle => {
                self.negotiation = Negotiation::Outstanding;
                self.offer_epoch += 1;
                vec![
                    SignalingAction::SetRemoteDescription { sdp },
                    SignalingAction::CreateAnswer {
                        epoch: self.offer_epoch,
                    },
                ]
            }
            // A re-offer while our answer is still outstanding **supersedes**, exactly as
            // `setRemoteDescription(offer)` does in a browser. It is not a protocol violation:
            // `signaling.md`'s single-offer rule is per negotiation, and the host re-offers
            // precisely when we asked it to — an ICE restart, or a reattach hint racing the offer
            // already in flight. Closing on it (`4400`) ended sessions the client had itself
            // asked to renegotiate.
            //
            // The superseded answer must not go out: it answers a remote description that no
            // longer exists. It is counted here and dropped in `on_local_event`.
            Negotiation::Outstanding => {
                self.offer_epoch += 1;
                vec![
                    SignalingAction::SetRemoteDescription { sdp },
                    SignalingAction::CreateAnswer {
                        epoch: self.offer_epoch,
                    },
                ]
            }
            // `Closed` cannot reach here — `on_frame` returns early for a closed driver — but a
            // frame after teardown is genuinely out of contract if it ever does.
            Negotiation::Closed => self.protocol_violation(),
        }
    }

    fn protocol_violation(&mut self) -> Vec<SignalingAction> {
        self.negotiation = Negotiation::Closed;
        vec![SignalingAction::Close {
            code: CloseCode::ProtocolError,
        }]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ice(c: &str) -> IceCandidate {
        IceCandidate {
            candidate: c.into(),
            sdp_mid: Some("0".into()),
            sdp_mline_index: Some(0),
        }
    }

    /// The `AnswerCreated` the engine would report for the offer the driver last admitted.
    ///
    /// Reads the epoch off the driver rather than hard-coding one, so a test that is not *about*
    /// superseding cannot quietly encode the wrong number. The superseding tests below quote their
    /// epochs literally, because there the number is the point.
    fn answer_now(d: &SignalingDriver, sdp: &str) -> LocalEvent {
        LocalEvent::AnswerCreated {
            sdp: sdp.into(),
            epoch: d.offer_epoch,
        }
    }

    fn offer(sdp: &str) -> SignalingFrame {
        SignalingFrame::Offer {
            sdp: sdp.into(),
            pc: None,
            offer_seq: None,
        }
    }

    #[test]
    fn happy_path_offer_answer_ice() {
        let mut d = SignalingDriver::new();

        // 1. host offer -> set remote + create answer
        let acts = d.on_frame(offer("OFFER"));
        assert_eq!(
            acts,
            vec![
                SignalingAction::SetRemoteDescription {
                    sdp: "OFFER".into()
                },
                SignalingAction::CreateAnswer {
                    epoch: d.offer_epoch
                },
            ]
        );
        assert!(d.offer_outstanding());

        // 2. engine produced the answer -> set local + send answer, tagged with this driver's PC
        let acts = d.on_local_event(answer_now(&d, "ANSWER"));
        assert_eq!(
            acts,
            vec![
                SignalingAction::SetLocalDescription {
                    sdp: "ANSWER".into()
                },
                SignalingAction::SendAnswer {
                    sdp: "ANSWER".into(),
                    pc: PeerConnectionId::Video,
                },
            ]
        );
        assert!(!d.offer_outstanding());

        // 3. remote trickle ICE -> add remote
        let acts = d.on_frame(SignalingFrame::Ice {
            candidate: ice("cand-remote"),
            pc: None,
        });
        assert_eq!(
            acts,
            vec![SignalingAction::AddRemoteIce {
                candidate: ice("cand-remote")
            }]
        );

        // 4. local trickle ICE -> send local, tagged with the PC
        let acts = d.on_local_event(LocalEvent::LocalIce {
            candidate: ice("cand-local"),
        });
        assert_eq!(
            acts,
            vec![SignalingAction::SendLocalIce {
                candidate: ice("cand-local"),
                pc: PeerConnectionId::Video,
            }]
        );

        assert!(!d.is_closed());
    }

    #[test]
    fn restart_ice_asks_the_host_and_the_fresh_offer_is_accepted() {
        // POL-02: the whole recovery path. The old driver closed the socket with 4400 the moment
        // the host re-offered, so every ICE restart hung up on the host.
        let mut d = SignalingDriver::for_pc(PeerConnectionId::Audio);
        let _ = d.on_frame(SignalingFrame::Offer {
            sdp: "O1".into(),
            pc: Some(PeerConnectionId::Audio),
            offer_seq: None,
        });
        let _ = d.on_local_event(answer_now(&d, "A1"));

        assert_eq!(
            d.request_restart_ice(),
            vec![SignalingAction::SendRestartIce {
                pc: PeerConnectionId::Audio
            }]
        );

        // The host, as offerer, sends a fresh offer for that PC — which must be answered, not
        // treated as a contract violation.
        let acts = d.on_frame(SignalingFrame::Offer {
            sdp: "O2".into(),
            pc: Some(PeerConnectionId::Audio),
            offer_seq: None,
        });
        assert_eq!(
            acts,
            vec![
                SignalingAction::SetRemoteDescription { sdp: "O2".into() },
                SignalingAction::CreateAnswer {
                    epoch: d.offer_epoch
                },
            ]
        );
        assert!(!d.is_closed());

        let acts = d.on_local_event(answer_now(&d, "A2"));
        assert_eq!(
            acts,
            vec![
                SignalingAction::SetLocalDescription { sdp: "A2".into() },
                SignalingAction::SendAnswer {
                    sdp: "A2".into(),
                    pc: PeerConnectionId::Audio,
                },
            ]
        );
    }

    #[test]
    fn an_answer_created_after_a_restart_is_dropped() {
        // The race the engine actually hits: `create-answer` is asynchronous, so its promise can
        // resolve *after* we have asked the host to redo ICE. That answer describes the offer the
        // host has already replaced - sending it applies a local description derived from a stale
        // remote one and wedges the PeerConnection. It must be dropped, not sent.
        let mut d = SignalingDriver::new();
        let _ = d.on_frame(offer("O1"));
        let _ = d.on_local_event(answer_now(&d, "A1"));

        assert_eq!(
            d.request_restart_ice(),
            vec![SignalingAction::SendRestartIce {
                pc: PeerConnectionId::Video
            }]
        );
        // No offer is outstanding between the restart request and the host's fresh offer.
        assert!(!d.offer_outstanding());
        assert_eq!(
            d.on_local_event(answer_now(&d, "STALE")),
            Vec::new(),
            "an answer with no offer outstanding must not reach the wire"
        );
        assert!(!d.is_closed(), "a stale answer is not a protocol violation");

        // The answer to the post-restart offer is sent normally.
        let _ = d.on_frame(offer("O2"));
        assert_eq!(
            d.on_local_event(answer_now(&d, "A2")),
            vec![
                SignalingAction::SetLocalDescription { sdp: "A2".into() },
                SignalingAction::SendAnswer {
                    sdp: "A2".into(),
                    pc: PeerConnectionId::Video,
                },
            ]
        );
    }

    #[test]
    fn a_restart_is_refused_while_an_offer_is_still_unanswered() {
        // Asking for a new offer with one already in flight is the same two-remote-descriptions
        // race the offer guard exists to prevent.
        let mut d = SignalingDriver::new();
        let _ = d.on_frame(offer("O1"));
        assert!(d.offer_outstanding());
        assert_eq!(d.request_restart_ice(), Vec::new());
        assert!(
            !d.is_closed(),
            "a refused restart must not tear the socket down"
        );

        // Once the offer is answered, the restart is allowed.
        let _ = d.on_local_event(answer_now(&d, "A1"));
        assert_eq!(
            d.request_restart_ice(),
            vec![SignalingAction::SendRestartIce {
                pc: PeerConnectionId::Video
            }]
        );
    }

    #[test]
    fn many_sequential_offers_are_all_answered() {
        // Reattach re-offers too, and a long session can restart ICE repeatedly.
        let mut d = SignalingDriver::new();
        for round in 0..5 {
            let acts = d.on_frame(offer(&format!("O{round}")));
            assert_eq!(acts.len(), 2, "round {round} must be answered, not refused");
            let _ = d.on_local_event(answer_now(&d, &format!("A{round}")));
            assert!(!d.is_closed(), "round {round} closed the socket");
        }
    }

    /// A re-offer arriving while our answer is outstanding **supersedes**; it is not a violation.
    ///
    /// This used to close the socket with `4400`, and that is what ended live sessions: the client
    /// asks for a restart (or its reattach hint races the offer already in flight), the host does
    /// exactly as asked and re-offers, and the client tears the session down for it. A browser's
    /// `setRemoteDescription(offer)` simply replaces the pending remote description, and
    /// `signaling.md`'s single-offer rule is per negotiation, not per socket.
    ///
    /// The load-bearing assertion is the last one: **exactly one answer goes out, for the newest
    /// offer**. The superseded answer describes a remote description that no longer exists, and
    /// sending it would apply a local description derived from the wrong remote one.
    #[test]
    fn a_re_offer_while_one_is_outstanding_supersedes_it() {
        let mut d = SignalingDriver::new();

        // Offer 1 is applied and an answer is asked for.
        assert_eq!(
            d.on_frame(offer("OFFER1")),
            vec![
                SignalingAction::SetRemoteDescription {
                    sdp: "OFFER1".into()
                },
                SignalingAction::CreateAnswer {
                    epoch: d.offer_epoch
                },
            ]
        );

        // Offer 2 arrives with that answer still in flight. No close, and the new offer is applied.
        assert_eq!(
            d.on_frame(offer("OFFER2")),
            vec![
                SignalingAction::SetRemoteDescription {
                    sdp: "OFFER2".into()
                },
                SignalingAction::CreateAnswer {
                    epoch: d.offer_epoch
                },
            ]
        );
        assert!(!d.is_closed(), "a re-offer must never close the socket");

        // The answer to OFFER1 lands first and is dropped: it answers a description that is gone.
        assert!(
            d.on_local_event(LocalEvent::AnswerCreated {
                sdp: "ANSWER1".into(),
                epoch: 1,
            })
            .is_empty(),
            "the superseded answer must not be sent"
        );

        // The answer to OFFER2 is the one that goes out.
        assert_eq!(
            d.on_local_event(LocalEvent::AnswerCreated {
                sdp: "ANSWER2".into(),
                epoch: 2,
            }),
            vec![
                SignalingAction::SetLocalDescription {
                    sdp: "ANSWER2".into()
                },
                SignalingAction::SendAnswer {
                    sdp: "ANSWER2".into(),
                    pc: PeerConnectionId::Video,
                },
            ]
        );
        // Answered, so the negotiation is idle again and a further offer is ordinary.
        assert!(!d.is_closed());
        assert_eq!(
            d.on_frame(offer("OFFER3")),
            vec![
                SignalingAction::SetRemoteDescription {
                    sdp: "OFFER3".into()
                },
                SignalingAction::CreateAnswer {
                    epoch: d.offer_epoch
                },
            ]
        );
    }

    /// An engine that answers *every* offer it is given, rather than deferring latest-wins.
    ///
    /// The driver is engine-agnostic — some engines do not defer, answering every offer — so all
    /// three answers can arrive. The epoch handles that identically to the deferring case: two are stale,
    /// one is current. Named for what it covers rather than for a count, because counting is
    /// exactly what this replaced.
    #[test]
    fn an_engine_that_answers_every_offer_still_sends_only_the_newest() {
        let mut d = SignalingDriver::new();
        let _ = d.on_frame(offer("OFFER1"));
        let _ = d.on_frame(offer("OFFER2"));
        let _ = d.on_frame(offer("OFFER3"));
        assert!(!d.is_closed());

        for (stale, epoch) in [("ANSWER1", 1), ("ANSWER2", 2)] {
            assert!(
                d.on_local_event(LocalEvent::AnswerCreated {
                    sdp: stale.into(),
                    epoch,
                })
                .is_empty(),
                "{stale} answers a superseded offer and must be dropped"
            );
        }
        assert_eq!(
            d.on_local_event(LocalEvent::AnswerCreated {
                sdp: "ANSWER3".into(),
                epoch: 3,
            }),
            vec![
                SignalingAction::SetLocalDescription {
                    sdp: "ANSWER3".into()
                },
                SignalingAction::SendAnswer {
                    sdp: "ANSWER3".into(),
                    pc: PeerConnectionId::Video,
                },
            ]
        );
    }

    /// The case the epoch exists for, and the one a count of superseded offers gets wrong.
    ///
    /// The engine applies offers **latest-wins**: an offer that is itself superseded while queued
    /// never reaches `create-answer` and never produces an answer at all. So two re-offers inside
    /// one outstanding exchange yield only *two* answers — for O1 and O3 — not three. A counter
    /// incremented per offer would owe three drops, spend two, and keep a permanent residue that
    /// suppresses every later answer, including the recovery ladder's. That is the original stall,
    /// reintroduced one layer down.
    ///
    /// With an epoch there is nothing to spend: O1's answer is stale, O3's is current, exactly one
    /// answer goes out, and the driver is immediately ready for the next negotiation.
    #[test]
    fn two_re_offers_in_one_exchange_still_send_exactly_one_answer() {
        let mut d = SignalingDriver::new();
        let _ = d.on_frame(offer("O1"));
        let _ = d.on_frame(offer("O2"));
        let _ = d.on_frame(offer("O3"));
        assert!(!d.is_closed(), "re-offers must never close the socket");

        // O2 was superseded while queued, so the engine never asked for an answer to it: only O1's
        // and O3's `create-answer` ever complete.
        assert!(
            d.on_local_event(LocalEvent::AnswerCreated {
                sdp: "A1".into(),
                epoch: 1,
            })
            .is_empty(),
            "the answer to the superseded O1 must not be sent"
        );
        assert_eq!(
            d.on_local_event(LocalEvent::AnswerCreated {
                sdp: "A3".into(),
                epoch: 3,
            }),
            vec![
                SignalingAction::SetLocalDescription { sdp: "A3".into() },
                SignalingAction::SendAnswer {
                    sdp: "A3".into(),
                    pc: PeerConnectionId::Video,
                },
            ],
            "the answer to the newest offer must go out"
        );

        // Answered and idle: no residue, so an ordinary restart and its re-offer work immediately.
        assert!(!d.offer_outstanding());
        assert_eq!(
            d.request_restart_ice(),
            vec![SignalingAction::SendRestartIce {
                pc: PeerConnectionId::Video
            }]
        );
        let acts = d.on_frame(offer("O4"));
        assert_eq!(
            acts,
            vec![
                SignalingAction::SetRemoteDescription { sdp: "O4".into() },
                SignalingAction::CreateAnswer { epoch: 4 },
            ]
        );
        assert_eq!(
            d.on_local_event(LocalEvent::AnswerCreated {
                sdp: "A4".into(),
                epoch: 4,
            }),
            vec![
                SignalingAction::SetLocalDescription { sdp: "A4".into() },
                SignalingAction::SendAnswer {
                    sdp: "A4".into(),
                    pc: PeerConnectionId::Video,
                },
            ],
            "a later negotiation must not be suppressed by anything the supersedes left behind"
        );
    }

    /// Three re-offers, same shape. The counter's residue grew with the number of re-offers; the
    /// epoch does not care how many there were.
    #[test]
    fn three_re_offers_leave_no_residue() {
        let mut d = SignalingDriver::new();
        for sdp in ["O1", "O2", "O3", "O4"] {
            let _ = d.on_frame(offer(sdp));
        }
        assert!(!d.is_closed());

        // Only the first and the last ever reached `create-answer`.
        assert!(d
            .on_local_event(LocalEvent::AnswerCreated {
                sdp: "A1".into(),
                epoch: 1,
            })
            .is_empty());
        assert_eq!(
            d.on_local_event(LocalEvent::AnswerCreated {
                sdp: "A4".into(),
                epoch: 4,
            })
            .len(),
            2,
            "the answer to the newest offer must go out"
        );

        // And the negotiation after it is ordinary.
        let acts = d.on_frame(offer("O5"));
        assert_eq!(acts.len(), 2);
        assert_eq!(
            d.on_local_event(LocalEvent::AnswerCreated {
                sdp: "A5".into(),
                epoch: 5,
            })
            .len(),
            2
        );
    }

    /// The ICE-recovery ladder replaces the driver mid-exchange, and the epoch must survive it.
    ///
    /// `arm_recovery_attempt` swaps in a new driver per restart attempt, but only the *driver* is
    /// swapped: the engine's in-flight claim, its deferred offer, and any `create-answer` promise
    /// still resolving all outlive the swap. A replacement that began again at 0 would hand the
    /// host's post-restart offer epoch 1 — the same epoch a pre-restart promise is already carrying
    /// — and that stale answer would be sent against a remote description it was never created
    /// for. The epoch is per PeerConnection for the life of the session, not per driver instance.
    #[test]
    fn a_driver_replaced_by_ice_recovery_keeps_its_offer_epoch() {
        let mut d = SignalingDriver::for_pc(PeerConnectionId::Video);

        // An exchange is in flight: the host offered, and our `create-answer` has not resolved.
        let acts = d.on_frame(offer("O1"));
        assert_eq!(
            acts,
            vec![
                SignalingAction::SetRemoteDescription { sdp: "O1".into() },
                SignalingAction::CreateAnswer { epoch: 1 },
            ]
        );
        assert!(d.offer_outstanding());

        // ICE drops. The ladder replaces the driver and asks it for the restart, exactly as
        // `arm_recovery_attempt` does.
        let carried = d.offer_epoch();
        d = SignalingDriver::for_pc_continuing(PeerConnectionId::Video, carried);
        assert_eq!(
            d.request_restart_ice(),
            vec![SignalingAction::SendRestartIce {
                pc: PeerConnectionId::Video
            }],
            "the replacement must start with no offer outstanding, or the restart is refused"
        );

        // The host re-offers. Its epoch must be *past* anything a pre-restart promise carries.
        let acts = d.on_frame(offer("O2"));
        assert_eq!(
            acts,
            vec![
                SignalingAction::SetRemoteDescription { sdp: "O2".into() },
                SignalingAction::CreateAnswer { epoch: 2 },
            ],
            "the post-restart offer must not reuse an epoch a stale promise still quotes"
        );

        // The pre-restart promise finally resolves. Its answer is stale and must be dropped.
        assert!(
            d.on_local_event(LocalEvent::AnswerCreated {
                sdp: "A1".into(),
                epoch: 1,
            })
            .is_empty(),
            "the answer created before the restart must not be sent against the fresh offer"
        );

        // The answer to the post-restart offer is the one that goes out, exactly once.
        assert_eq!(
            d.on_local_event(LocalEvent::AnswerCreated {
                sdp: "A2".into(),
                epoch: 2,
            }),
            vec![
                SignalingAction::SetLocalDescription { sdp: "A2".into() },
                SignalingAction::SendAnswer {
                    sdp: "A2".into(),
                    pc: PeerConnectionId::Video,
                },
            ]
        );
        assert!(!d.offer_outstanding());
    }

    /// The seeding is load-bearing, and this is the falsifiable form of that claim: a replacement
    /// built with `for_pc` restarts at 0, so the post-restart offer collides with the epoch the
    /// stale promise carries and the stale answer would be accepted.
    #[test]
    fn a_replacement_that_restarts_the_epoch_would_accept_the_stale_answer() {
        let mut d = SignalingDriver::for_pc(PeerConnectionId::Video);
        let _ = d.on_frame(offer("O1"));

        // The bug: `for_pc` instead of `for_pc_continuing`.
        d = SignalingDriver::for_pc(PeerConnectionId::Video);
        let _ = d.request_restart_ice();
        let acts = d.on_frame(offer("O2"));
        assert_eq!(
            acts,
            vec![
                SignalingAction::SetRemoteDescription { sdp: "O2".into() },
                SignalingAction::CreateAnswer { epoch: 1 },
            ],
            "a restarted epoch reissues 1 — the collision this test exists to name"
        );
        assert!(
            !d.on_local_event(LocalEvent::AnswerCreated {
                sdp: "A1".into(),
                epoch: 1,
            })
            .is_empty(),
            "with a restarted epoch the stale answer is indistinguishable from the fresh one, \
             which is precisely why the replacement must carry the epoch forward"
        );
    }

    #[test]
    fn bye_closes_normally() {
        let mut d = SignalingDriver::new();
        let _ = d.on_frame(offer("O"));
        let acts = d.on_frame(SignalingFrame::Bye);
        assert_eq!(
            acts,
            vec![SignalingAction::Close {
                code: CloseCode::Normal
            }]
        );
        assert_eq!(CloseCode::Normal.as_u16(), 1000);
        assert!(CloseCode::Normal.is_graceful());
        assert!(d.is_closed());
    }

    #[test]
    fn an_in_band_error_is_surfaced_before_the_close() {
        // POL-17: the message used to be dropped and the socket closed with a graceful 1000, so a
        // host abort was indistinguishable from `bye`.
        let mut d = SignalingDriver::new();
        let acts = d.on_frame(SignalingFrame::Error {
            message: "encoder unavailable".into(),
            code: None,
            pc: None,
        });
        assert_eq!(
            acts,
            vec![
                SignalingAction::ReportError {
                    message: "encoder unavailable".into(),
                    code: None,
                    pc: PeerConnectionId::Video,
                },
                SignalingAction::Close {
                    code: CloseCode::Abnormal(1011)
                },
            ]
        );
        assert!(!CloseCode::Abnormal(1011).is_graceful());
        assert!(d.is_closed());
    }

    #[test]
    fn an_unknown_error_code_is_handled_as_before_and_kept_for_the_report() {
        // Amendment 42: "a client treats an `error` with no `code`, or a `code` it does not know,
        // as before".
        let mut d = SignalingDriver::for_pc(PeerConnectionId::Audio);
        let code = SignalingErrorCode::Other("some_future_code".into());
        let acts = d.on_frame(SignalingFrame::Error {
            message: "m".into(),
            code: Some(code.clone()),
            pc: Some(PeerConnectionId::Audio),
        });
        assert_eq!(
            acts,
            vec![
                SignalingAction::ReportError {
                    message: "m".into(),
                    code: Some(code),
                    pc: PeerConnectionId::Audio,
                },
                SignalingAction::Close {
                    code: CloseCode::Abnormal(1011)
                },
            ]
        );
        assert!(d.is_closed());
    }

    #[test]
    fn taken_over_closes_as_a_takeover_with_1000_on_the_wire() {
        // Amendment 54: "The client treats it as `4410`: it does not mint a token or reconnect."
        // The driver closes as `TakenOver`; the client's wire code for it is a plain `1000`,
        // because `4410` is a control-plane code. `1011` would read as a dropped socket that
        // policy recovers from.
        assert_eq!(CloseCode::TakenOver.client_wire_code(), 1000);
        assert_eq!(CloseCode::Abnormal(1011).client_wire_code(), 1011);
        assert_eq!(CloseCode::Normal.client_wire_code(), 1000);
        let mut d = SignalingDriver::new();
        let acts = d.on_frame(SignalingFrame::Error {
            message: "taken over".into(),
            code: Some(SignalingErrorCode::TakenOver),
            pc: None,
        });
        assert_eq!(
            acts,
            vec![
                SignalingAction::ReportError {
                    message: "taken over".into(),
                    code: Some(SignalingErrorCode::TakenOver),
                    pc: PeerConnectionId::Video,
                },
                SignalingAction::Close {
                    code: CloseCode::TakenOver
                },
            ]
        );
        assert!(d.is_closed());
    }

    #[test]
    fn a_takeover_refusal_is_reported_and_leaves_the_socket_and_negotiation_alone() {
        // Amendment 42: "Nothing else changes: the session keeps running, the WebSocket stays
        // open, and the client gets no media on that `pc`."
        for code in [
            SignalingErrorCode::TakeoverAbandoned,
            SignalingErrorCode::TakeoverRateLimited,
        ] {
            for pc in [PeerConnectionId::Video, PeerConnectionId::Audio] {
                let mut d = SignalingDriver::for_pc(pc);
                let acts = d.on_frame(SignalingFrame::Error {
                    message: "no media for you".into(),
                    code: Some(code.clone()),
                    pc: Some(pc),
                });
                assert_eq!(
                    acts,
                    vec![SignalingAction::ReportError {
                        message: "no media for you".into(),
                        code: Some(code.clone()),
                        pc,
                    }],
                    "{code:?} on {pc:?}"
                );
                assert!(!d.is_closed(), "{code:?} on {pc:?} must not close");
                // The driver still answers the next offer.
                let next = d.on_frame(SignalingFrame::Offer {
                    sdp: "v=0".into(),
                    pc: Some(pc),
                    offer_seq: None,
                });
                assert!(matches!(
                    next.first(),
                    Some(SignalingAction::SetRemoteDescription { .. })
                ));
            }
        }
    }

    #[test]
    fn client_only_frames_from_the_host_are_protocol_errors() {
        for frame in [
            SignalingFrame::Answer {
                sdp: "A".into(),
                pc: None,
                offer_seq: None,
                accepts: None,
            },
            SignalingFrame::RestartIce { pc: None },
        ] {
            let mut d = SignalingDriver::new();
            assert_eq!(
                d.on_frame(frame),
                vec![SignalingAction::Close {
                    code: CloseCode::ProtocolError
                }]
            );
            assert!(d.is_closed());
        }
    }

    #[test]
    fn ws_close_codes_map_to_outcomes() {
        for (raw, expected) in [
            (1000u16, CloseCode::Normal),
            (4401, CloseCode::TokenInvalid),
            (4404, CloseCode::SessionNotFound),
            (4409, CloseCode::SessionNotAssigned),
            (4410, CloseCode::TakenOver),
            (4500, CloseCode::RelayUnavailable),
            (4400, CloseCode::ProtocolError),
        ] {
            let mut d = SignalingDriver::new();
            assert_eq!(d.on_ws_close(raw), expected);
            assert!(d.is_closed());
            assert_eq!(expected.as_u16(), raw);
        }
    }

    #[test]
    fn an_abnormal_close_is_not_laundered_into_a_graceful_one() {
        // POL-16: 1006 is what a real network drop produces. Mapping it to Normal made a dropped
        // socket look like the host saying `bye`.
        for raw in [1006u16, 1001, 1011, 3000, 4999] {
            let mut d = SignalingDriver::new();
            let observed = d.on_ws_close(raw);
            assert_eq!(observed, CloseCode::Abnormal(raw));
            assert_eq!(observed.as_u16(), raw, "the raw code must survive");
            assert!(
                !observed.is_graceful(),
                "close {raw} must not read as a graceful end"
            );
        }
    }

    #[test]
    fn ice_frame_wire_shape() {
        let c = ice("candidate:1 1 udp 2 1.2.3.4 5 typ host");
        let v: serde_json::Value = serde_json::to_value(SignalingFrame::Ice {
            candidate: c,
            pc: None,
        })
        .unwrap();
        assert_eq!(v["type"], "ice");
        assert_eq!(v["candidate"]["sdpMid"], "0");
        assert_eq!(v["candidate"]["sdpMLineIndex"], 0);
        assert!(v.get("pc").is_none(), "video omits pc for old hosts");
    }

    #[test]
    fn an_audio_answer_carries_its_pc_on_the_wire() {
        // POL-03: with no `pc` field the server reads every frame as the video PC, so an audio
        // answer was unrepresentable.
        let v = serde_json::to_value(SignalingFrame::Answer {
            sdp: "S".into(),
            pc: Some(PeerConnectionId::Audio),
            offer_seq: None,
            accepts: None,
        })
        .unwrap();
        assert_eq!(
            v,
            serde_json::json!({ "type": "answer", "sdp": "S", "pc": "audio" })
        );
    }

    #[test]
    fn an_audio_ice_frame_names_its_pc_on_the_wire() {
        // POL-03: absent `pc` means *video* to the server, so an audio candidate sent without it
        // is added to the wrong PeerConnection.
        let v = serde_json::to_value(SignalingFrame::Ice {
            candidate: ice("candidate:1 1 udp 2 1.2.3.4 5 typ host"),
            pc: Some(PeerConnectionId::Audio),
        })
        .unwrap();
        assert_eq!(v["type"], "ice");
        assert_eq!(v["pc"], "audio");
    }

    #[test]
    fn an_audio_driver_tags_both_of_its_outbound_frames() {
        // The end-to-end version of the above: whatever the audio driver emits must carry its PC,
        // so a caller cannot accidentally send an audio answer the server reads as video.
        let mut d = SignalingDriver::for_pc(PeerConnectionId::Audio);
        let _ = d.on_frame(SignalingFrame::Offer {
            sdp: "A".into(),
            pc: Some(PeerConnectionId::Audio),
            offer_seq: None,
        });
        assert!(d
            .on_local_event(answer_now(&d, "AA"))
            .contains(&SignalingAction::SendAnswer {
                sdp: "AA".into(),
                pc: PeerConnectionId::Audio,
            }));
        assert_eq!(
            d.on_local_event(LocalEvent::LocalIce {
                candidate: ice("cand")
            }),
            vec![SignalingAction::SendLocalIce {
                candidate: ice("cand"),
                pc: PeerConnectionId::Audio,
            }]
        );
    }

    #[test]
    fn restart_ice_wire_shape() {
        let v = serde_json::to_value(SignalingFrame::RestartIce {
            pc: Some(PeerConnectionId::Video),
        })
        .unwrap();
        assert_eq!(
            v,
            serde_json::json!({ "type": "restart_ice", "pc": "video" })
        );
    }

    // --- #304 separate audio/video PeerConnection routing -----------------------------

    #[test]
    fn peer_connection_routing_defaults_to_video() {
        // Absent, "video", and any unknown value → video (backwards-compatible default);
        // only "audio" selects the audio PC.
        assert_eq!(peer_connection_of(None), PeerConnectionId::Video);
        assert_eq!(peer_connection_of(Some("video")), PeerConnectionId::Video);
        assert_eq!(peer_connection_of(Some("bogus")), PeerConnectionId::Video);
        assert_eq!(peer_connection_of(Some("audio")), PeerConnectionId::Audio);
    }

    #[test]
    fn pc_wire_helpers() {
        assert_eq!(PeerConnectionId::Video.as_str(), "video");
        assert_eq!(PeerConnectionId::Audio.as_str(), "audio");
        // is_video drives whether outbound frames omit `pc` (video) or tag it (audio).
        assert!(PeerConnectionId::Video.is_video());
        assert!(!PeerConnectionId::Audio.is_video());
    }

    #[test]
    fn the_two_peer_connections_negotiate_independently() {
        let mut video = SignalingDriver::new();
        let mut audio = SignalingDriver::for_pc(PeerConnectionId::Audio);
        assert_eq!(video.pc(), PeerConnectionId::Video);
        assert_eq!(audio.pc(), PeerConnectionId::Audio);

        let _ = video.on_frame(offer("V"));
        assert!(video.offer_outstanding());

        // An audio offer while the video offer is outstanding is fine: separate drivers.
        let acts = audio.on_frame(SignalingFrame::Offer {
            sdp: "A".into(),
            pc: Some(PeerConnectionId::Audio),
            offer_seq: None,
        });
        assert_eq!(
            acts,
            vec![
                SignalingAction::SetRemoteDescription { sdp: "A".into() },
                SignalingAction::CreateAnswer {
                    epoch: audio.offer_epoch
                },
            ]
        );
        assert!(!video.is_closed());
        assert!(!audio.is_closed());

        // Restarting audio ICE leaves video untouched.
        let _ = audio.on_local_event(answer_now(&audio, "AA"));
        assert_eq!(
            audio.request_restart_ice(),
            vec![SignalingAction::SendRestartIce {
                pc: PeerConnectionId::Audio
            }]
        );
        assert!(video.offer_outstanding());
        assert!(!video.is_closed());
    }

    #[test]
    fn the_authenticated_url_helper_rejects_smuggled_credentials() {
        // POL-30: this is reachable from the default build now, so the guard is actually tested.
        assert_eq!(
            authenticated_websocket_url("wss://host/v1/signal", "tok"),
            Ok("wss://host/v1/signal?token=tok".to_string())
        );
        assert!(authenticated_websocket_url("wss://host/v1/signal", "").is_err());
        assert!(authenticated_websocket_url("https://host/v1/signal", "tok").is_err());
        assert!(authenticated_websocket_url("wss://user:pw@host/v1/signal", "tok").is_err());
        assert!(authenticated_websocket_url("wss://host/v1/signal?token=other", "tok").is_err());
        assert!(authenticated_websocket_url("wss://host/v1/signal#frag", "tok").is_err());
    }
}
