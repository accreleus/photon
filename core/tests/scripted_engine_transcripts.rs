//! The engine side of the takeover and re-attach transcripts (ACC-46, P06-020).
//!
//! `fixtures/transcripts/signaling-takeover.json` and `signaling-reattach.json` are replayed
//! through the player *policy* in `player_policy.rs` (`p06_014_*`, `p06_013_*`). This file replays
//! the same transcripts' frames and socket closes through a [`ScriptedEngine`]: a deterministic
//! stand-in for the GStreamer engine's signaling half, built from the real [`SignalingDriver`]
//! (one per pc, as the engine runs them). It checks what the *engine* decides, which is not what
//! policy decides:
//!
//! * which action each inbound frame produces, and what the engine puts on the wire when it closes
//!   the socket itself (`1000` for `taken_over`, which policy still hears about as `4410`;
//!   `1011` for an error with no code or an unknown one);
//! * whether the socket is still open afterwards, cross-checked against the policy expectation
//!   recorded in the same transcript;
//! * how each close code is classified, and that no `restart_ice` can be sent while the socket is
//!   down but can be on a replacement socket;
//! * offer-epoch fencing across a re-attach: the replacement socket continues the epoch, so the
//!   answer to an offer from before the drop is never sent.
//!
//! **What is deliberately not here.** *Whether* to ask for `restart_ice` after a re-attach, and
//! when to stop asking (`holds`, the 60 s window, `reattaches`), is a policy decision. The
//! transcripts' `reattaches` expectation and the timing are therefore asserted only by the policy
//! suite; this file checks the driver can emit `restart_ice` for exactly the peers the transcript
//! names and nothing more.

use std::path::{Path, PathBuf};

use quasar_client_core::{
    signaling::{CloseCode, LocalEvent, PeerConnectionId, SignalingAction, SignalingDriver},
    wire::{SignalingErrorCode, SignalingFrame},
};
use serde_json::Value;

fn repository_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("core sits below the repository root")
        .to_owned()
}

fn read_transcript(name: &str) -> Value {
    let path = repository_root().join("fixtures/transcripts").join(name);
    let raw = std::fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("read {}: {error}", path.display()));
    serde_json::from_str(&raw).unwrap_or_else(|error| panic!("parse {}: {error}", path.display()))
}

const PEERS: [PeerConnectionId; 2] = [PeerConnectionId::Video, PeerConnectionId::Audio];

fn slot(pc: PeerConnectionId) -> usize {
    match pc {
        PeerConnectionId::Video => 0,
        PeerConnectionId::Audio => 1,
    }
}

fn peer_named(name: &str) -> PeerConnectionId {
    match name {
        "video" => PeerConnectionId::Video,
        "audio" => PeerConnectionId::Audio,
        other => panic!("unknown peer {other:?}"),
    }
}

/// The signaling half of an engine: one driver per pc on one socket, replaced on a re-attach.
struct ScriptedEngine {
    drivers: [SignalingDriver; 2],
    socket_open: bool,
    /// The last offer epoch each pc handed out, carried across sockets.
    epochs: [u64; 2],
    /// Close codes the engine itself put on the wire, in order.
    wire_closes: Vec<u16>,
    /// What the engine reported to policy as the close code when it closed (`TakenOver` is `4410`).
    reported_closes: Vec<u16>,
    /// Every `error` the engine surfaced to policy: its pc and its code.
    reports: Vec<(PeerConnectionId, Option<SignalingErrorCode>)>,
    /// How many replacement sockets passed the epoch-fencing check.
    fenced_reattaches: u32,
}

impl ScriptedEngine {
    /// A session that is up: both pcs offered, answered and quiet on the first socket.
    fn playing() -> Self {
        let mut engine = Self {
            drivers: [
                SignalingDriver::for_pc(PeerConnectionId::Video),
                SignalingDriver::for_pc(PeerConnectionId::Audio),
            ],
            socket_open: true,
            epochs: [0, 0],
            wire_closes: Vec::new(),
            reported_closes: Vec::new(),
            reports: Vec::new(),
            fenced_reattaches: 0,
        };
        for pc in PEERS {
            let epoch = engine.offer_and_answer(pc);
            assert_eq!(epoch, 1, "the first offer on a fresh socket is epoch 1");
        }
        engine
    }

    /// The host offers on `pc`, and the engine's answer is created and sent. Returns the epoch.
    fn offer_and_answer(&mut self, pc: PeerConnectionId) -> u64 {
        let driver = &mut self.drivers[slot(pc)];
        let actions = driver.on_frame(SignalingFrame::Offer {
            sdp: "v=0\r\n".into(),
            pc: Some(pc),
            offer_seq: None,
        });
        let epoch = match actions.as_slice() {
            [SignalingAction::SetRemoteDescription { .. }, SignalingAction::CreateAnswer { epoch }] => {
                *epoch
            }
            other => panic!("an offer on an idle {pc:?} driver must be applied: {other:?}"),
        };
        let sent = driver.on_local_event(LocalEvent::AnswerCreated {
            sdp: "v=0\r\n".into(),
            epoch,
        });
        assert!(
            matches!(
                sent.as_slice(),
                [SignalingAction::SetLocalDescription { .. }, SignalingAction::SendAnswer { pc: answered, .. }]
                    if *answered == pc
            ),
            "the answer to the live offer goes out on its own pc: {sent:?}"
        );
        self.epochs[slot(pc)] = epoch;
        epoch
    }

    /// An inbound frame, routed to the driver of its pc. The engine closes the whole socket when
    /// the driver says to, with the code it would send, and tells policy the code it observed.
    fn receive(&mut self, frame: SignalingFrame) -> Vec<SignalingAction> {
        let pc = frame.peer();
        let actions = self.drivers[slot(pc)].on_frame(frame);
        for action in &actions {
            match action {
                SignalingAction::ReportError { code, pc, .. } => {
                    self.reports.push((*pc, code.clone()));
                }
                SignalingAction::Close { code } => {
                    self.wire_closes.push(code.client_wire_code());
                    self.reported_closes.push(code.as_u16());
                    self.socket_open = false;
                    // One socket carries both pcs: closing it ends the other driver too.
                    for driver in &mut self.drivers {
                        driver.on_ws_close(code.client_wire_code());
                    }
                }
                _ => {}
            }
        }
        actions
    }

    /// The socket closes under the engine with `code`; returns how the engine classifies it.
    fn peer_closes(&mut self, code: u16) -> CloseCode {
        let classified = self.drivers[0].on_ws_close(code);
        self.drivers[1].on_ws_close(code);
        self.socket_open = false;
        classified
    }

    /// A replacement socket comes up. Its drivers continue the offer epoch; this checks the
    /// fencing that gives: a host offer after the re-attach is a newer epoch, the answer to the
    /// pre-drop offer is dropped, and the answer to the new one is sent.
    fn reattach(&mut self) {
        assert!(
            !self.socket_open,
            "a replacement socket needs the old one gone"
        );
        let before = self.epochs;
        self.drivers = [
            SignalingDriver::for_pc_continuing(PeerConnectionId::Video, before[0]),
            SignalingDriver::for_pc_continuing(PeerConnectionId::Audio, before[1]),
        ];
        self.socket_open = true;
        for pc in PEERS {
            let driver = &mut self.drivers[slot(pc)];
            assert!(!driver.is_closed() && !driver.offer_outstanding());
            let stale = driver.on_local_event(LocalEvent::AnswerCreated {
                sdp: "v=0\r\n".into(),
                epoch: before[slot(pc)],
            });
            assert!(
                stale.is_empty(),
                "{pc:?}: an answer made on the old socket must not be sent: {stale:?}"
            );
            let epoch = self.offer_and_answer(pc);
            assert_eq!(epoch, before[slot(pc)] + 1, "{pc:?}: the epoch continues");
        }
        self.fenced_reattaches += 1;
    }

    /// What the engine would put on `pc`'s socket if asked for `restart_ice` now.
    fn restart_ice(&mut self, pc: PeerConnectionId) -> Vec<SignalingAction> {
        self.drivers[slot(pc)].request_restart_ice()
    }
}

fn steps(transcript: &Value) -> &Vec<Value> {
    transcript["steps"].as_array().expect("steps")
}

#[test]
fn the_scripted_engine_closes_and_reports_as_the_takeover_transcripts_expect() {
    let document = read_transcript("signaling-takeover.json");
    let mut seen_taken_over = false;
    let mut seen_abandoned = false;
    let mut seen_rate_limited = false;
    let mut seen_unknown = false;
    let mut seen_close_4410 = false;
    for transcript in document["transcripts"].as_array().expect("transcripts") {
        let name = transcript["name"].as_str().expect("a name");
        let expect = &transcript["expect"];
        let mut engine = ScriptedEngine::playing();
        let mut reattached = false;
        for step in steps(transcript) {
            if step.as_str() == Some("socket_open") {
                engine.reattach();
                reattached = true;
                continue;
            }
            let Some(object) = step.as_object() else {
                continue;
            };
            if let Some(received) = object.get("receive") {
                let frame: SignalingFrame = serde_json::from_value(received.clone())
                    .unwrap_or_else(|error| panic!("{name}: a wire frame: {error}"));
                let SignalingFrame::Error { code, pc, .. } = frame.clone() else {
                    panic!("{name}: only error frames are scripted");
                };
                let pc = pc.unwrap_or_default();
                let wire_closes_before = engine.wire_closes.len();
                let actions = engine.receive(frame);
                assert!(
                    matches!(
                        actions.first(),
                        Some(SignalingAction::ReportError { pc: reported, code: reported_code, .. })
                            if *reported == pc && *reported_code == code
                    ),
                    "{name}: the error reaches policy first, on its own pc, with its code: {actions:?}"
                );
                let closed_by_engine = engine.wire_closes.len() > wire_closes_before;
                match code {
                    Some(SignalingErrorCode::TakenOver) => {
                        seen_taken_over = true;
                        assert!(closed_by_engine, "{name}");
                        assert_eq!(
                            engine.wire_closes.last(),
                            Some(&1000),
                            "{name}: the wire code"
                        );
                        assert_eq!(
                            engine.reported_closes.last(),
                            Some(&4410),
                            "{name}: reported"
                        );
                    }
                    Some(SignalingErrorCode::TakeoverAbandoned) => {
                        seen_abandoned = true;
                        assert!(!closed_by_engine && engine.socket_open, "{name}");
                        assert_eq!(actions.len(), 1, "{name}");
                    }
                    Some(SignalingErrorCode::TakeoverRateLimited) => {
                        seen_rate_limited = true;
                        assert!(!closed_by_engine && engine.socket_open, "{name}");
                        assert_eq!(actions.len(), 1, "{name}");
                    }
                    Some(SignalingErrorCode::Other(_)) | None => {
                        seen_unknown = true;
                        assert!(closed_by_engine, "{name}");
                        assert_eq!(
                            engine.wire_closes.last(),
                            Some(&1011),
                            "{name}: the wire code"
                        );
                        assert_eq!(
                            engine.reported_closes.last(),
                            Some(&1011),
                            "{name}: reported"
                        );
                    }
                }
            } else if let Some(close) = object.get("close") {
                let code = u16::try_from(close.as_u64().expect("a close code")).unwrap();
                let classified = engine.peer_closes(code);
                if code == 4410 {
                    seen_close_4410 = true;
                    assert_eq!(classified, CloseCode::TakenOver, "{name}");
                }
            }
        }

        // Socket state against the policy expectation recorded in the same transcript. The engine
        // keeps its socket exactly when policy is left with a live stream, or with the one
        // problem (`takeover_abandoned` on video) where policy ends the stream itself; and it is
        // gone exactly when policy reports the takeover.
        let playing_and_kept = expect["phase"] == "Playing" && expect["media_kept"] == true;
        let abandoned = expect["problem"] == "TakeoverAbandoned";
        if engine.socket_open {
            assert!(
                playing_and_kept || abandoned,
                "{name}: the engine kept its socket but policy does not expect a live stream"
            );
        } else {
            assert_eq!(
                expect["phase"], "TakenOver",
                "{name}: the engine's socket is gone but policy does not expect a takeover"
            );
        }
        if reattached {
            assert!(engine.fenced_reattaches > 0, "{name}");
        }

        // The takeover reports the engine surfaced are what policy's `holds` are built from: a
        // peer is held exactly when the engine reported `takeover_rate_limited` on it.
        if let Some(holds) = expect.get("holds") {
            let mut expected: Vec<usize> = holds
                .as_array()
                .expect("holds")
                .iter()
                .map(|peer| slot(peer_named(peer.as_str().expect("a peer"))))
                .collect();
            expected.sort();
            let mut reported: Vec<usize> = engine
                .reports
                .iter()
                .filter(|(_, code)| *code == Some(SignalingErrorCode::TakeoverRateLimited))
                .map(|(pc, _)| slot(*pc))
                .collect();
            reported.sort();
            reported.dedup();
            assert_eq!(reported, expected, "{name}: holds vs rate-limited reports");
        }

        // `restart_ice` that policy made after the window: the engine can emit it on the open
        // socket for exactly those peers, and for no peer whose socket it has closed.
        let policy_restarts: Vec<PeerConnectionId> = expect
            .get("restart_ice")
            .and_then(Value::as_array)
            .map(|peers| {
                peers
                    .iter()
                    .map(|peer| peer_named(peer.as_str().expect("a peer")))
                    .collect()
            })
            .unwrap_or_default();
        for pc in PEERS {
            let emitted = engine.restart_ice(pc);
            if engine.socket_open && policy_restarts.contains(&pc) {
                assert_eq!(
                    emitted,
                    vec![SignalingAction::SendRestartIce { pc }],
                    "{name}"
                );
            }
            if !engine.socket_open {
                assert!(
                    emitted.is_empty(),
                    "{name}: no restart_ice on a closed socket"
                );
            }
        }
    }
    assert!(
        seen_taken_over && seen_abandoned && seen_rate_limited && seen_unknown && seen_close_4410,
        "the takeover transcripts must cover taken_over, takeover_abandoned, \
         takeover_rate_limited, an unknown code and a 4410 close"
    );
}

#[test]
fn the_scripted_engine_classifies_closes_and_fences_epochs_as_the_reattach_transcripts_script() {
    let document = read_transcript("signaling-reattach.json");
    let mut reattaches = 0;
    let mut closes_seen = std::collections::BTreeSet::new();
    for transcript in document["transcripts"].as_array().expect("transcripts") {
        let name = transcript["name"].as_str().expect("a name");
        let mut engine = ScriptedEngine::playing();
        let mut last_close: Option<CloseCode> = None;
        for step in steps(transcript) {
            // The engine stops once its ladder has run out, its socket with it; what replaces it
            // is a rebuild on a new socket (#49, "PeerConnection loss").
            if step.as_str() == Some("ice_failed") {
                engine.socket_open = false;
                continue;
            }
            if step.as_str() == Some("socket_open") {
                let terminal = matches!(
                    last_close,
                    Some(CloseCode::TakenOver | CloseCode::SessionNotFound)
                );
                assert!(
                    !terminal,
                    "{name}: a terminal close is never followed by a re-attach"
                );
                engine.reattach();
                last_close = None;
                reattaches += 1;
                continue;
            }
            let Some(code) = step.get("close").and_then(Value::as_u64) else {
                continue;
            };
            let code = u16::try_from(code).unwrap();
            // A close while the socket is already down is the *replacement* socket coming up and
            // being closed in turn (the `replacement-closes-*` transcripts).
            if !engine.socket_open {
                let terminal = matches!(
                    last_close,
                    Some(CloseCode::TakenOver | CloseCode::SessionNotFound)
                );
                assert!(
                    !terminal,
                    "{name}: nothing replaces a socket after a terminal close"
                );
                engine.reattach();
                reattaches += 1;
            }
            let classified = engine.peer_closes(code);
            closes_seen.insert(code);
            assert_eq!(
                classified.as_u16(),
                code,
                "{name}: the code survives classification"
            );
            let expected = match code {
                1006 => CloseCode::Abnormal(1006),
                4401 => CloseCode::TokenInvalid,
                4404 => CloseCode::SessionNotFound,
                4409 => CloseCode::SessionNotAssigned,
                4410 => CloseCode::TakenOver,
                4500 => CloseCode::RelayUnavailable,
                other => panic!("{name}: close {other} is not one the transcripts script"),
            };
            assert_eq!(classified, expected, "{name}");
            assert!(
                !classified.is_graceful(),
                "{name}: a drop is never a graceful end"
            );
            for pc in PEERS {
                assert!(
                    engine.restart_ice(pc).is_empty(),
                    "{name}: no restart_ice can be sent while the socket is down"
                );
            }
            last_close = Some(classified);
        }
    }
    assert!(
        reattaches >= 3,
        "the transcripts re-attach too rarely to check fencing"
    );
    for code in [1006, 4401, 4404, 4409, 4410, 4500] {
        assert!(
            closes_seen.contains(&code),
            "no transcript closes with {code}"
        );
    }
}

#[test]
fn the_scripted_engine_can_ask_for_restart_ice_on_a_replacement_socket() {
    // The one engine-side fact about `restart_ice` after a re-attach: it can be sent on the new
    // socket. Whether it is, and for which peers, is the policy suite's decision.
    let mut engine = ScriptedEngine::playing();
    engine.peer_closes(1006);
    engine.reattach();
    for pc in PEERS {
        assert_eq!(
            engine.restart_ice(pc),
            vec![SignalingAction::SendRestartIce { pc }]
        );
    }
}
