use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};

use quasar_client_core::{
    input::{ClockSync, InputEvent},
    signaling::{CloseCode, LocalEvent, PeerConnectionId, SignalingAction, SignalingDriver},
    wire::{normalize_sdp, Direction, SdpSignature, SignalingErrorCode, SignalingFrame},
    CONTRACT_VERSION,
};
use serde::Deserialize;
use serde_json::{Map, Value};

const CURRENT: &str = "git-730d128";
const PREVIOUS: &str = "git-ab2f4ac";
// The release before PREVIOUS. Kept because the additive boundary it defines (no `ice_servers`, no
// microphone m-line, no `4410`, no H.265/AV1) is still true of a host that old.
const LEGACY: &str = "p9-02";
// The revisions each pack pins are deliberately *not* mirrored here as constants. They used to
// be, and half the provenance test was `assert_eq!(manifest.field, THE_CONSTANT_ABOVE)` — a value
// compared against a copy of itself, which one edit changes in both places. `protocol.pin` is the
// independent source for the protocol revision, and `scripts/check/derive-wire-fixtures.py` is the
// independent check on the Quasar one.

#[derive(Debug, Deserialize)]
struct Manifest {
    schema_version: u32,
    compatibility: String,
    protocol: Revision,
    derived_from: Vec<String>,
    #[serde(default)]
    previous_compatible: Option<String>,
    #[serde(default)]
    selection_reason: Option<String>,
    #[serde(default)]
    additive_differences_in_current: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct Revision {
    #[serde(default)]
    label: Option<String>,
    revision: String,
}

fn repository_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("core crate must be below the repository root")
        .to_owned()
}

fn fixture_root(pack: &str) -> PathBuf {
    repository_root().join("fixtures/quasar-wire").join(pack)
}

/// Every pack, newest first, found by walking `previous_compatible` from the current pack.
///
/// The walk must end (a cycle would loop here) and must account for exactly the pack directories
/// on disk, so a pack nobody links to, or a link to a missing one, fails instead of going untested.
fn packs() -> Vec<String> {
    let mut chain = vec![CURRENT.to_owned()];
    while let Some(next) = {
        let manifest: Manifest = serde_json::from_value(read_json(
            fixture_root(chain.last().unwrap()).join("manifest.json"),
        ))
        .unwrap();
        manifest.previous_compatible
    } {
        assert!(
            !chain.contains(&next),
            "previous_compatible loops at {next}"
        );
        chain.push(next);
    }
    let mut on_disk: Vec<String> = fs::read_dir(repository_root().join("fixtures/quasar-wire"))
        .unwrap()
        .filter_map(Result::ok)
        .filter(|entry| entry.path().is_dir())
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    let mut walked = chain.clone();
    on_disk.sort();
    walked.sort();
    assert_eq!(
        walked, on_disk,
        "previous_compatible must reach every pack on disk"
    );
    chain
}

fn read(path: impl AsRef<Path>) -> String {
    let path = path.as_ref();
    fs::read_to_string(path).unwrap_or_else(|error| panic!("read {}: {error}", path.display()))
}

fn read_json(path: impl AsRef<Path>) -> Value {
    let path = path.as_ref();
    serde_json::from_str(&read(path))
        .unwrap_or_else(|error| panic!("parse {}: {error}", path.display()))
}

fn object<'a>(value: &'a Value, context: &str) -> &'a Map<String, Value> {
    value
        .as_object()
        .unwrap_or_else(|| panic!("{context} must be an object"))
}

fn array<'a>(value: &'a Value, context: &str) -> &'a Vec<Value> {
    value
        .as_array()
        .unwrap_or_else(|| panic!("{context} must be an array"))
}

fn materialize_signaling_frame(root: &Path, template: &Value) -> Value {
    let mut materialized = object(template, "signaling frame template").clone();
    if let Some(relative) = materialized.remove("sdp_fixture") {
        let relative = relative.as_str().expect("sdp_fixture must be a string");
        materialized.insert("sdp".to_owned(), Value::String(read(root.join(relative))));
    }
    Value::Object(materialized)
}

#[test]
fn fixture_provenance_is_coherent_with_the_protocol_pin_and_its_named_sources() {
    let current: Manifest =
        serde_json::from_value(read_json(fixture_root(CURRENT).join("manifest.json"))).unwrap();
    let previous: Manifest =
        serde_json::from_value(read_json(fixture_root(PREVIOUS).join("manifest.json"))).unwrap();
    let legacy: Manifest =
        serde_json::from_value(read_json(fixture_root(LEGACY).join("manifest.json"))).unwrap();

    // The one genuinely independent cross-check: `protocol.pin` is written by the submodule
    // bump, the manifest by whoever refreshed the fixtures, and they must agree.
    let pin = read(repository_root().join("protocol.pin"));
    let pinned: Vec<&str> = pin.split_whitespace().collect();
    assert_eq!(
        pinned.as_slice(),
        [CONTRACT_VERSION, current.protocol.revision.as_str()],
        "the current pack's protocol revision disagrees with protocol.pin"
    );
    assert_eq!(current.protocol.label.as_deref(), Some(CONTRACT_VERSION));

    // The packs describe each other, so a rename or a re-point breaks the pair rather than
    // silently orphaning one of them.
    assert_eq!(current.compatibility, "current");
    assert_eq!(previous.compatibility, "previous");
    assert_eq!(legacy.compatibility, "legacy");
    assert_eq!(current.previous_compatible.as_deref(), Some(PREVIOUS));
    assert_eq!(previous.previous_compatible.as_deref(), Some(LEGACY));
    assert_eq!(previous.protocol.label.as_deref(), Some(PREVIOUS));
    assert_eq!(legacy.protocol.label.as_deref(), Some(LEGACY));
    for (newer, older) in [(&current, &previous), (&previous, &legacy)] {
        assert_ne!(
            newer.protocol.revision, older.protocol.revision,
            "two packs pin the same protocol revision, so there is no boundary between them"
        );
    }
    assert_eq!(current.schema_version, previous.schema_version);
    assert_eq!(current.schema_version, legacy.schema_version);
    // The chain ends at the oldest pack, and is exactly these three.
    assert!(
        legacy.previous_compatible.is_none(),
        "the oldest pack names a predecessor"
    );
    assert_eq!(packs(), [CURRENT, PREVIOUS, LEGACY]);

    // `derived_from` used to be asserted only to have `len() >= 10` — a list of ten strings that
    // named nothing real would have passed. The protocol files it names are in this repository
    // and must exist; the Quasar ones are in another repository and are checked by
    // `scripts/check/derive-wire-fixtures.py` when that checkout is present.
    let current_protocol_sources: Vec<&String> = current
        .derived_from
        .iter()
        .filter(|path| path.starts_with("protocol/"))
        .collect();
    assert!(
        !current_protocol_sources.is_empty(),
        "a pack derived from no protocol document is not derived from anything checkable"
    );
    for source in current_protocol_sources {
        assert!(
            repository_root().join(source).is_file(),
            "derived_from names {source}, which does not exist"
        );
    }

    // The older packs derive from *older* protocol revisions, which are not the one checked out,
    // so their documents cannot be opened from here. What is checkable is that they say so: every
    // document one names is qualified with its own revision label, rather than pointing at
    // `protocol/` and quietly meaning today's copy.
    for older in [&previous, &legacy] {
        let older_label = older
            .protocol
            .label
            .as_deref()
            .expect("an older pack must label its revision");
        let qualified: Vec<&String> = older
            .derived_from
            .iter()
            .filter(|path| path.ends_with(".md") || path.ends_with(".yaml"))
            .collect();
        assert!(!qualified.is_empty(), "{older_label} names no document");
        for source in qualified {
            assert!(
                source.starts_with(&format!("{older_label}:")),
                "{older_label} names {source} without qualifying it with {older_label}; \
                 unqualified, it reads as today's document"
            );
        }
        assert!(older.selection_reason.is_some());
        assert!(older.additive_differences_in_current.len() >= 5);
    }
}

/// The pack says which of its content is hand-authored, and the claim is true both ways.
///
/// The README used to be the only place this was recorded, in prose. A pack that quietly began
/// hand-authoring a frame shape would still have read as source-derived.
#[test]
fn the_manifest_declares_what_is_hand_authored() {
    for pack in packs().iter().map(String::as_str) {
        let manifest = read_json(fixture_root(pack).join("manifest.json"));
        let provenance = object(&manifest["provenance"], "provenance");
        assert_eq!(
            provenance["derived_by"], "scripts/check/derive-wire-fixtures.py",
            "{pack}: the manifest must name the script that can re-derive it"
        );

        let derived = object(&provenance["derived"], "derived");
        for required in [
            "signaling.json:frames[].value",
            "control.json:websocket_close_codes",
            "input.json:messages",
            "input.json:channel",
        ] {
            assert!(
                derived.contains_key(required),
                "{pack}: provenance does not say where {required} comes from"
            );
        }

        // The SDP bodies are the honest exception: there is no machine-readable source for the
        // media sections, so they are typed by hand and say so.
        let hand: Vec<&str> = array(&provenance["hand_authored"], "hand_authored")
            .iter()
            .filter_map(Value::as_str)
            .collect();
        assert!(
            hand.contains(&"sdp/*.sdp"),
            "{pack}: the SDP bodies are hand-authored and the manifest must admit it"
        );
        assert!(
            provenance["hand_authored_reason"]
                .as_str()
                .is_some_and(|reason| reason.len() > 40),
            "{pack}: a hand-authored claim without a reason is an excuse, not provenance"
        );

        // And the exception is narrow: everything hand-authored is an SDP body, so no JSON
        // fixture can hide behind the same waiver.
        for entry in &hand {
            assert!(
                entry.starts_with("sdp/"),
                "{pack}: {entry} is outside the hand-authored SDP exception"
            );
        }
    }
}

#[test]
fn normalized_sdp_goldens_replay_exactly() {
    for pack in packs().iter().map(String::as_str) {
        let sdp_root = fixture_root(pack).join("sdp");
        let expected = read_json(sdp_root.join("signatures.json"));
        let cases = object(&expected, "signature file")["cases"]
            .as_object()
            .expect("signature cases must be an object");
        assert!(!cases.is_empty(), "{pack} has no SDP cases");

        let fixture_names: BTreeSet<_> = fs::read_dir(&sdp_root)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| path.extension().is_some_and(|extension| extension == "sdp"))
            .map(|path| path.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        let golden_names: BTreeSet<_> = cases.keys().cloned().collect();
        assert_eq!(fixture_names, golden_names, "{pack} fixture/golden drift");

        for (name, golden) in cases {
            let source = read(sdp_root.join(name));
            let normalized = normalize_sdp(&source).unwrap();
            let expected: SdpSignature = serde_json::from_value(golden.clone()).unwrap();
            assert_eq!(
                normalized, expected,
                "normalized SDP drift in {pack}/{name}"
            );

            let retained = serde_json::to_string(&normalized).unwrap();
            for forbidden in [
                "ice-ufrag",
                "ice-pwd",
                "fingerprint",
                "candidate:",
                "192.0.2.1",
                "source-derived-fixture",
            ] {
                assert!(
                    !retained.contains(forbidden),
                    "{pack}/{name} retained volatile value {forbidden}"
                );
            }
        }
    }
}

#[test]
fn current_wire_signature_matrix_covers_every_source_equivalence_class() {
    let signatures = read_json(fixture_root(CURRENT).join("sdp/signatures.json"));
    let cases = object(&signatures, "signature file")["cases"]
        .as_object()
        .unwrap();

    let mut codec_names = BTreeSet::new();
    let mut directions = BTreeSet::new();
    let mut extensions = BTreeSet::new();
    let mut has_application = false;
    for signature in cases.values() {
        let signature: SdpSignature = serde_json::from_value(signature.clone()).unwrap();
        for media in signature.media {
            codec_names.extend(media.codecs.values().map(|codec| codec.name.clone()));
            if let Some(direction) = media.direction {
                directions.insert(direction);
            }
            extensions.extend(media.extensions);
            has_application |= media.kind == "application"
                && media
                    .formats
                    .iter()
                    .any(|format| format == "webrtc-datachannel");
        }
    }

    for required in ["H264", "H265", "AV1", "OPUS", "RTX", "RED", "ULPFEC"] {
        assert!(
            codec_names.contains(required),
            "missing codec class {required}"
        );
    }
    assert!(directions.contains(&Direction::SendOnly));
    assert!(directions.contains(&Direction::RecvOnly));
    assert!(
        has_application,
        "input DataChannel section is not represented"
    );
    assert!(extensions.contains("http://www.webrtc.org/experiments/rtp-hdrext/abs-capture-time"));
    assert!(extensions
        .contains("http://www.ietf.org/id/draft-holmer-rmcat-transport-wide-cc-extensions-01"));

    let invariants = read_json(fixture_root(CURRENT).join("invariants.json"));
    assert_eq!(
        invariants["audio_disabled_peer_connections"],
        serde_json::json!(["video"])
    );
    assert_eq!(invariants["swap"]["signaling_frames"], 0);
    assert_eq!(invariants["takeover"]["displaced_close_code"], 4410);
    assert_eq!(invariants["takeover"]["auto_reconnect"], false);
}

#[test]
fn signaling_frames_have_only_canonical_shapes_and_references() {
    for pack in packs().iter().map(String::as_str) {
        let root = fixture_root(pack);
        let signaling = read_json(root.join("signaling.json"));
        let frames = array(&signaling["frames"], "signaling frames");
        let mut kinds = BTreeSet::new();
        let mut restart_pcs = BTreeSet::new();

        for frame in frames {
            assert!(matches!(
                frame["direction"].as_str(),
                Some("host_to_client" | "client_to_host" | "both")
            ));
            let value = object(&frame["value"], "signaling frame value");
            let kind = value["type"].as_str().expect("frame needs a type");
            kinds.insert(kind.to_owned());
            let allowed: BTreeSet<&str> = match kind {
                "offer" | "answer" => ["type", "pc", "sdp_fixture"].into_iter().collect(),
                "ice" => ["type", "pc", "candidate"].into_iter().collect(),
                "restart_ice" => ["type", "pc"].into_iter().collect(),
                // `code` and `pc` arrived with amendments 42 and 54.
                "error" => ["type", "message", "code", "pc"].into_iter().collect(),
                "bye" => ["type"].into_iter().collect(),
                other => panic!("unsupported signaling type {other}"),
            };
            assert!(value.keys().all(|key| allowed.contains(key.as_str())));

            if let Some(pc) = value.get("pc") {
                assert!(matches!(pc.as_str(), Some("video" | "audio")));
            }
            if let Some(relative) = value.get("sdp_fixture").and_then(Value::as_str) {
                assert!(
                    root.join(relative).is_file(),
                    "missing SDP fixture {relative}"
                );
            }
            if kind == "ice" {
                assert_eq!(value["candidate"]["candidate"], "<redacted-candidate>");
                assert!(value["candidate"].get("sdpMid").is_some());
                assert!(value["candidate"].get("sdpMLineIndex").is_some());
            }
            if kind == "restart_ice" {
                restart_pcs.insert(value["pc"].as_str().unwrap().to_owned());
            }

            let materialized = materialize_signaling_frame(&root, &frame["value"]);
            let decoded: SignalingFrame = serde_json::from_value(materialized.clone())
                .unwrap_or_else(|error| panic!("{pack} canonical frame decode failed: {error}"));
            assert_eq!(
                serde_json::to_value(decoded).unwrap(),
                materialized,
                "{pack} frame did not replay byte-shape-equivalently"
            );
        }

        assert_eq!(
            kinds,
            ["answer", "bye", "error", "ice", "offer", "restart_ice"]
                .into_iter()
                .map(str::to_owned)
                .collect()
        );
        assert_eq!(
            restart_pcs,
            ["audio", "video"].into_iter().map(str::to_owned).collect()
        );
    }
}

/// Drive one frame through a real [`SignalingDriver`] and return what it asked for.
fn drive(driver: &mut SignalingDriver, root: &Path, template: &Value) -> Vec<SignalingAction> {
    let frame: SignalingFrame = serde_json::from_value(materialize_signaling_frame(root, template))
        .expect("a fixture frame must decode into the shared wire type");
    driver.on_frame(frame)
}

/// A driver per PeerConnection, as `signaling.md` requires and production does.
fn drivers() -> BTreeMap<PeerConnectionId, SignalingDriver> {
    [PeerConnectionId::Video, PeerConnectionId::Audio]
        .into_iter()
        .map(|pc| (pc, SignalingDriver::for_pc(pc)))
        .collect()
}

/// Every host→client frame in both packs, dispatched through the real answerer.
///
/// The frames used to be decoded and thrown away, which is why POL-02 was invisible: a fixture
/// that parses proves the *shape* is right and says nothing about what the client does with it.
/// Each frame here is fed to a `SignalingDriver` and the actions it returns are asserted, so the
/// pack is exercising the state machine a session actually runs on.
#[test]
fn every_host_frame_in_both_packs_drives_the_real_answerer() {
    for pack in packs().iter().map(String::as_str) {
        let root = fixture_root(pack);
        let signaling = read_json(root.join("signaling.json"));
        let mut dispatched = 0_usize;

        for template in array(&signaling["frames"], "frames") {
            let name = template["name"].as_str().expect("frame name");
            let direction = template["direction"].as_str().expect("frame direction");
            if direction == "client_to_host" {
                // Answers and restart requests are ours to send, not to receive; the driver
                // rejects them as protocol violations and that is asserted separately.
                continue;
            }
            let value = &template["value"];
            let pc = value["pc"].as_str().map_or(PeerConnectionId::Video, |pc| {
                if pc == "audio" {
                    PeerConnectionId::Audio
                } else {
                    PeerConnectionId::Video
                }
            });
            let mut driver = SignalingDriver::for_pc(pc);
            let actions = drive(&mut driver, &root, value);
            dispatched += 1;

            match value["type"].as_str().expect("frame type") {
                "offer" => {
                    // The two halves of answering: apply the remote description, then ask the
                    // engine for an answer. Anything less and the session never negotiates.
                    assert!(
                        matches!(actions.first(), Some(SignalingAction::SetRemoteDescription { sdp }) if !sdp.is_empty()),
                        "{pack}/{name}: an offer must set the remote description, got {actions:?}"
                    );
                    let epoch = create_answer_epoch(&actions).unwrap_or_else(|| {
                        panic!("{pack}/{name}: an offer must ask for an answer, got {actions:?}")
                    });
                    assert!(driver.offer_outstanding());

                    // And the answer goes back out on the PeerConnection the offer arrived on —
                    // the whole point of the `pc` amendment.
                    let answered = driver.on_local_event(LocalEvent::AnswerCreated {
                        sdp: "v=0\r\n".into(),
                        epoch,
                    });
                    assert!(
                        matches!(
                            answered.last(),
                            Some(SignalingAction::SendAnswer { pc: sent, .. }) if *sent == pc
                        ),
                        "{pack}/{name}: the answer must carry pc={pc:?}, got {answered:?}"
                    );
                    assert!(!driver.offer_outstanding());
                }
                "ice" => {
                    assert!(
                        matches!(actions.as_slice(), [SignalingAction::AddRemoteIce { .. }]),
                        "{pack}/{name}: a candidate must reach the engine, got {actions:?}"
                    );
                    assert!(!driver.is_closed(), "{pack}/{name}: ice must not close");
                }
                "error" => {
                    // POL-17: the host's diagnostic used to be dropped on the floor. It must be
                    // surfaced, with its `code` and its `pc` (amendment 42: absent means video).
                    let code = value["code"]
                        .as_str()
                        .map(|code| SignalingErrorCode::from(code.to_owned()));
                    assert_eq!(
                        actions.first(),
                        Some(&SignalingAction::ReportError {
                            message: value["message"].as_str().unwrap().to_owned(),
                            code: code.clone(),
                            pc,
                        }),
                        "{pack}/{name}: the host's error must be surfaced as sent"
                    );
                    match code {
                        // Amendment 42: "the session keeps running, the WebSocket stays open".
                        Some(
                            SignalingErrorCode::TakeoverAbandoned
                            | SignalingErrorCode::TakeoverRateLimited,
                        ) => {
                            assert_eq!(actions.len(), 1, "{pack}/{name}: {actions:?}");
                            assert!(!driver.is_closed(), "{pack}/{name}: must not close");
                        }
                        // Amendment 54: "The client treats it as `4410`". The driver closes as a
                        // takeover; its wire code is a plain `1000`, because `4410` is a
                        // control-plane code.
                        Some(SignalingErrorCode::TakenOver) => {
                            assert_eq!(
                                actions.last(),
                                Some(&SignalingAction::Close {
                                    code: CloseCode::TakenOver
                                })
                            );
                            assert_eq!(CloseCode::TakenOver.client_wire_code(), 1000);
                            assert!(driver.is_closed());
                        }
                        // No code or an unknown one: "as before". A host abort is not a graceful
                        // hang-up, so the socket closes as abnormal.
                        None | Some(SignalingErrorCode::Other(_)) => {
                            assert_eq!(
                                actions.last(),
                                Some(&SignalingAction::Close {
                                    code: CloseCode::Abnormal(1011)
                                })
                            );
                            assert!(driver.is_closed());
                        }
                    }
                }
                "bye" => {
                    assert_eq!(
                        actions.as_slice(),
                        [SignalingAction::Close {
                            code: CloseCode::Normal
                        }]
                    );
                    assert!(driver.is_closed());
                }
                other => panic!("{pack}/{name}: unhandled host frame type {other}"),
            }
        }

        assert!(
            dispatched >= 4,
            "{pack}: only {dispatched} host frames were dispatched"
        );
    }
}

/// Amendments 42 and 54 (ACC-40 / P06-014): the current pack carries an `error` frame for every
/// documented `code`, on both PeerConnections where the code takes a `pc`, plus one unknown code.
/// The previous pack predates them and must not.
#[test]
fn the_current_pack_covers_every_signaling_error_code() {
    let codes_in = |pack: &str| -> BTreeSet<(String, Option<String>)> {
        let signaling = read_json(fixture_root(pack).join("signaling.json"));
        array(&signaling["frames"], "frames")
            .iter()
            .map(|frame| &frame["value"])
            .filter(|value| value["type"] == "error")
            .filter_map(|value| {
                let code = value["code"].as_str()?.to_owned();
                Some((code, value["pc"].as_str().map(str::to_owned)))
            })
            .collect()
    };
    let current = codes_in(CURRENT);
    for expected in [
        ("taken_over", None),
        ("takeover_abandoned", Some("video")),
        ("takeover_abandoned", Some("audio")),
        ("takeover_rate_limited", Some("video")),
        ("takeover_rate_limited", Some("audio")),
    ] {
        let expected = (expected.0.to_owned(), expected.1.map(str::to_owned));
        assert!(
            current.contains(&expected),
            "{CURRENT}: no error frame for {expected:?}"
        );
    }
    assert!(
        current.iter().any(|(code, _)| matches!(
            SignalingErrorCode::from(code.clone()),
            SignalingErrorCode::Other(_)
        )),
        "{CURRENT}: no error frame with a code this build does not know"
    );
    // `code` arrived with amendments 42 and 54, so the previous pack (amendment 69) has it and
    // the legacy pack does not.
    assert!(
        !codes_in(PREVIOUS).is_empty(),
        "{PREVIOUS}: no error frame with a code"
    );
    assert!(codes_in(LEGACY).is_empty(), "{LEGACY} predates `code`");
}

/// The client→host frames are the ones this role *sends*; receiving one is a protocol violation.
#[test]
fn client_frames_replayed_at_the_answerer_are_refused() {
    for pack in packs().iter().map(String::as_str) {
        let root = fixture_root(pack);
        let signaling = read_json(root.join("signaling.json"));
        for template in array(&signaling["frames"], "frames") {
            if template["direction"].as_str() != Some("client_to_host") {
                continue;
            }
            let name = template["name"].as_str().expect("frame name");
            let mut driver = SignalingDriver::new();
            let actions = drive(&mut driver, &root, &template["value"]);
            assert!(
                driver.is_closed(),
                "{pack}/{name}: receiving our own frame must tear the handshake down, got {actions:?}"
            );
        }
    }
}

/// The recovery sequences, replayed through the driver instead of through a model of themselves.
///
/// The previous version re-implemented the suppression bookkeeping in local `BTreeSet`s and then
/// asserted the fixture's own step list was internally consistent — it tested a model of itself
/// and would have passed against a driver that did nothing.
///
/// ## Two components, one sequence
///
/// `host_offer_count` counts offers **the relay emitted**, which is what the fixture records: the
/// relay deliberately fails open and re-offers when a restart arrives with an offer still
/// unanswered. What this client does with that second offer is a separate question, and the
/// answer is that `SignalingDriver` treats it as a protocol violation and closes
/// (`signaling.rs`: "an offer while the previous one is still unanswered would race two remote
/// descriptions onto one PeerConnection"). Both are asserted here, separately, because collapsing
/// them is how the old test managed to agree with itself: the relay's count comes from the
/// fixture, and the client's response comes from the driver.
#[test]
fn recovery_sequences_replay_through_the_real_driver() {
    for pack in packs().iter().map(String::as_str) {
        let root = fixture_root(pack);
        let signaling = read_json(root.join("signaling.json"));
        let sequences = array(&signaling["recovery_sequences"], "recovery sequences");
        assert!(!sequences.is_empty(), "{pack}: no recovery sequences");

        for sequence in sequences {
            let name = sequence["name"].as_str().expect("sequence name");
            let mut drivers = drivers();
            // Offers the relay emitted, per PC — the fixture's own quantity.
            let mut relay_offers: BTreeMap<PeerConnectionId, u64> = BTreeMap::new();
            // Offers this client accepted, which is smaller exactly when the relay failed open.
            let mut accepted: BTreeMap<PeerConnectionId, u64> = BTreeMap::new();
            let mut refused: BTreeMap<PeerConnectionId, u64> = BTreeMap::new();
            let mut restarts_sent: BTreeMap<PeerConnectionId, u64> = BTreeMap::new();
            let mut restarts_suppressed: BTreeMap<PeerConnectionId, u64> = BTreeMap::new();
            let mut answers_sent: BTreeMap<PeerConnectionId, u64> = BTreeMap::new();
            // The epoch of the newest `CreateAnswer` per PC, as the driver issued it.
            let mut pending_epoch: BTreeMap<PeerConnectionId, u64> = BTreeMap::new();
            // The epoch of the offer that was superseded, kept to prove its answer is dropped.
            let mut superseded_epoch: BTreeMap<PeerConnectionId, u64> = BTreeMap::new();

            for step in array(&sequence["steps"], "recovery steps") {
                if let Some(template) = step.get("receive") {
                    let pc = pc_of_template(template);
                    let driver = drivers.get_mut(&pc).expect("a driver per pc");
                    let closed_before = driver.is_closed();
                    let actions = drive(driver, &root, template);
                    if template["type"] == "offer" {
                        *relay_offers.entry(pc).or_default() += 1;
                        if let Some(epoch) = create_answer_epoch(&actions) {
                            *accepted.entry(pc).or_default() += 1;
                            // A second CreateAnswer with the previous one unanswered is a
                            // supersede; remember the epoch it replaced.
                            if let Some(previous) = pending_epoch.insert(pc, epoch) {
                                superseded_epoch.insert(pc, previous);
                            }
                        } else if !closed_before {
                            assert_eq!(
                                actions.as_slice(),
                                [SignalingAction::Close {
                                    code: CloseCode::ProtocolError
                                }],
                                "{pack}/{name}: an offer this client refuses must close with a \
                                 protocol error, got {actions:?}"
                            );
                            *refused.entry(pc).or_default() += 1;
                        }
                    }
                } else if let Some(template) = step.get("send") {
                    let pc = pc_of_template(template);
                    let driver = drivers.get_mut(&pc).expect("a driver per pc");
                    match template["type"].as_str().expect("step type") {
                        "answer" => {
                            let outstanding = driver.offer_outstanding();
                            // An answer to an offer that has since been superseded must be
                            // dropped: it describes a remote description that no longer exists,
                            // and sending it would wedge the PeerConnection. Asserted before the
                            // live one, because a driver that ignored the epoch would pass the
                            // live check and fail here.
                            if let Some(stale) = superseded_epoch.get(&pc).copied() {
                                let dropped = driver.on_local_event(LocalEvent::AnswerCreated {
                                    sdp: "v=0\r\n".into(),
                                    epoch: stale,
                                });
                                assert!(
                                    dropped.is_empty(),
                                    "{pack}/{name}: the superseded offer's answer (epoch {stale}) \
                                     must be dropped, got {dropped:?}"
                                );
                            }

                            let epoch = pending_epoch.get(&pc).copied().unwrap_or_default();
                            let actions = driver.on_local_event(LocalEvent::AnswerCreated {
                                sdp: "v=0\r\n".into(),
                                epoch,
                            });
                            let went_out = actions
                                .iter()
                                .any(|action| matches!(action, SignalingAction::SendAnswer { .. }));
                            assert_eq!(
                                went_out, outstanding,
                                "{pack}/{name}: an answer must go out exactly when an offer is \
                                 outstanding"
                            );
                            if went_out {
                                *answers_sent.entry(pc).or_default() += 1;
                            }
                        }
                        "restart_ice" => {
                            // The real suppression, and the reason it exists: asking for a new
                            // offer while one is unanswered is the race the guard prevents.
                            let outstanding = driver.offer_outstanding();
                            // A closed driver refuses everything, which is correct and
                            // uninteresting: counting those as suppressions would fold the
                            // aftermath of the protocol error into the one-shot guard this is
                            // measuring.
                            let closed = driver.is_closed();
                            let actions = driver.request_restart_ice();
                            if actions.is_empty() {
                                if !closed {
                                    *restarts_suppressed.entry(pc).or_default() += 1;
                                    assert!(
                                        outstanding,
                                        "{pack}/{name}: a restart was suppressed with no offer \
                                         outstanding and an open driver"
                                    );
                                }
                            } else {
                                assert_eq!(
                                    actions.as_slice(),
                                    [SignalingAction::SendRestartIce { pc }],
                                    "{pack}/{name}: a restart must name its own PeerConnection"
                                );
                                *restarts_sent.entry(pc).or_default() += 1;
                                assert!(!outstanding);
                            }
                        }
                        other => panic!("{pack}/{name}: unhandled send step {other}"),
                    }
                } else if let Some(expectation) = step.get("expect") {
                    for (field, pc) in [
                        ("host_offer_count", PeerConnectionId::Video),
                        ("video_host_offer_count", PeerConnectionId::Video),
                        ("audio_host_offer_count", PeerConnectionId::Audio),
                    ] {
                        if let Some(expected) = expectation.get(field).and_then(Value::as_u64) {
                            assert_eq!(
                                relay_offers.get(&pc).copied().unwrap_or_default(),
                                expected,
                                "{pack}/{name}: {field} — the sequence replayed a different \
                                 number of host offers than it claims"
                            );
                        }
                    }
                } else {
                    panic!("{pack}/{name} recovery step has no send, receive, or expect action");
                }
            }

            // Every sequence must exercise the driver, not merely be read by it.
            assert!(
                !relay_offers.is_empty(),
                "{pack}/{name}: no offer reached the driver"
            );

            if name == "buffered-video-offer-suppression" {
                let video = PeerConnectionId::Video;
                // The first two restarts arrive with an offer outstanding, so the driver holds
                // them: asking for a new offer with one already in flight is the race the guard
                // exists to prevent.
                assert_eq!(
                    restarts_suppressed.get(&video).copied().unwrap_or_default(),
                    2,
                    "{pack}/{name}: a restart asked for with an offer outstanding must be \
                     suppressed by the driver, not by the fixture's narration"
                );
                // The third, after the answer, goes out. This is the half that was missing: a
                // client that suppressed every restart could never ask for recovery at all.
                assert_eq!(
                    restarts_sent.get(&video).copied().unwrap_or_default(),
                    1,
                    "{pack}/{name}: once the answer is out the restart path reopens"
                );
                // The relay's fail-open second offer **supersedes** (#133) — it is not refused,
                // and the socket is not closed. Before that change this client answered a
                // re-offer it had itself asked for with a 4400, ending sessions mid-recovery.
                // Client and relay now agree, which is what makes the fixture's narrative true
                // rather than aspirational.
                assert_eq!(
                    refused.get(&video).copied().unwrap_or_default(),
                    0,
                    "{pack}/{name}: a re-offer must supersede, never close 4400"
                );
                assert_eq!(
                    accepted.get(&video).copied().unwrap_or_default(),
                    3,
                    "{pack}/{name}: every host offer in the sequence must be answerable"
                );
                // Exactly one answer, for the newest offer. Superseding is only correct if the
                // stale answer is dropped — the epoch check above is what proves it was.
                assert_eq!(
                    answers_sent.get(&video).copied().unwrap_or_default(),
                    1,
                    "{pack}/{name}: exactly one answer, and it belongs to the newest offer"
                );
            }

            if name == "audio-restart-is-independent" {
                // Per-PC independence, from the drivers themselves: what happened on video must
                // not have moved audio.
                assert!(
                    restarts_sent
                        .get(&PeerConnectionId::Audio)
                        .copied()
                        .unwrap_or_default()
                        > 0
                        || restarts_suppressed
                            .get(&PeerConnectionId::Audio)
                            .copied()
                            .unwrap_or_default()
                            > 0,
                    "{pack}/{name}: the audio PeerConnection was never driven"
                );
            }
        }
    }
}

/// The epoch of the `CreateAnswer` in `actions`, if the driver asked for one.
///
/// A real engine answers the create-answer request it was handed, and #133's whole mechanism is
/// that the request carries which offer it belongs to. A test that invented its own epoch would be
/// testing its own bookkeeping instead of the driver's.
fn create_answer_epoch(actions: &[SignalingAction]) -> Option<u64> {
    actions.iter().find_map(|action| match action {
        SignalingAction::CreateAnswer { epoch } => Some(*epoch),
        _ => None,
    })
}

fn pc_of_template(template: &Value) -> PeerConnectionId {
    match template["pc"].as_str() {
        Some("audio") => PeerConnectionId::Audio,
        _ => PeerConnectionId::Video,
    }
}

/// Every close code the pack records, classified by the code the production path uses.
///
/// `control.json` listed these and nothing ever fed them to anything. They now go through
/// `SignalingDriver::on_ws_close`, which is what the engine calls, and the classification each
/// one produces is asserted — including that every one of them terminates the driver, since a
/// closed socket cannot carry a later frame.
#[test]
fn every_close_code_in_the_pack_is_classified_by_the_real_driver() {
    // The variant each code must map to, spelled out. The previous version derived its
    // expectation as `code == 1000`, which is `CloseCode::is_graceful`'s own rule written a second
    // time — it agreed with the implementation by construction and would have kept agreeing if
    // `from_u16` started returning the wrong variant. What matters is *which* code you got, since
    // that is what policy branches on: `4404` says stop, `4409` says retry shortly, and swapping
    // them inverts the client's response to both.
    let expected = |code: u16| match code {
        1000 => Some(CloseCode::Normal),
        4401 => Some(CloseCode::TokenInvalid),
        4404 => Some(CloseCode::SessionNotFound),
        4409 => Some(CloseCode::SessionNotAssigned),
        4410 => Some(CloseCode::TakenOver),
        4500 => Some(CloseCode::RelayUnavailable),
        _ => None,
    };

    for pack in packs().iter().map(String::as_str) {
        let control = read_json(fixture_root(pack).join("control.json"));
        let codes = object(&control["websocket_close_codes"], "close codes");
        assert!(!codes.is_empty(), "{pack}: no close codes");

        for (raw, label) in codes {
            let code: u16 = raw.parse().expect("a numeric close code");
            let mut driver = SignalingDriver::new();
            let classified = driver.on_ws_close(code);

            assert!(
                driver.is_closed(),
                "{pack}: close {code} left the driver open"
            );
            assert_eq!(
                classified.as_u16(),
                code,
                "{pack}: close {code} ({label}) round-tripped to a different code"
            );

            // A code in the pack that this test has no opinion about is a code nobody decided how
            // to handle. Failing here is the point: adding one to the fixtures should force the
            // decision rather than silently inherit `Abnormal`.
            let want = expected(code).unwrap_or_else(|| {
                panic!(
                    "{pack}: close {code} ({label}) is in the pack with no expected classification"
                )
            });
            assert_eq!(
                classified, want,
                "{pack}: close {code} ({label}) classified as {classified:?}, not {want:?}"
            );

            // Graceful is a property of the *variant*, checked against the one code that is
            // actually a normal hang-up. Every application code is a fault of some kind.
            assert_eq!(
                classified.is_graceful(),
                want == CloseCode::Normal,
                "{pack}: close {code} ({label}) disagrees with itself about being graceful"
            );

            // A frame arriving after the close must be inert, whatever the code was.
            assert!(
                driver.on_frame(SignalingFrame::Bye).is_empty(),
                "{pack}: a frame after close {code} still produced actions"
            );
        }
    }
}

#[test]
fn input_fixtures_replay_through_the_shared_wire_types() {
    for pack in packs().iter().map(String::as_str) {
        let input = read_json(fixture_root(pack).join("input.json"));
        assert_eq!(input["channel"]["label"], "input");
        assert_eq!(input["channel"]["ordered"], true);
        assert_eq!(input["channel"]["reliable"], true);

        for message in array(&input["messages"], "input messages") {
            let encoded = serde_json::to_string(message).unwrap();
            let replayed = match message["t"].as_str().unwrap() {
                "ping" | "pong" => {
                    serde_json::to_value(ClockSync::from_wire_json(&encoded).unwrap()).unwrap()
                }
                _ => serde_json::to_value(InputEvent::from_wire_json(&encoded).unwrap()).unwrap(),
            };
            assert_eq!(&replayed, message, "{pack} input message failed replay");
        }
    }
}

/// The additive boundary, asserted as behaviour rather than as substrings.
///
/// The previous version invoked no production code at all: it read two JSON files and
/// `.contains()`-grepped their serialized text for `"H265"`/`"AV1"`. That passes if the fixture
/// mentions a codec in a comment and fails if a field is renamed, and it says nothing about
/// whether an older host's frames still work.
///
/// What the boundary actually means: **a client built for the current contract must still play a
/// session offered by a host speaking the previous one.** So every frame of the previous pack is
/// replayed through today's driver and has to negotiate, and the codec difference is read out of
/// the parsed signature rather than out of the file's text.
#[test]
fn the_legacy_pack_still_negotiates_against_todays_client() {
    let previous_root = fixture_root(LEGACY);
    let signaling = read_json(previous_root.join("signaling.json"));

    let mut offers = 0_usize;
    for template in array(&signaling["frames"], "frames") {
        if template["direction"].as_str() == Some("client_to_host")
            || template["value"]["type"] != "offer"
        {
            continue;
        }
        let mut driver = SignalingDriver::for_pc(pc_of_template(&template["value"]));
        let actions = drive(&mut driver, &previous_root, &template["value"]);
        let epoch = create_answer_epoch(&actions).unwrap_or_else(|| {
            panic!("an offer from the previous contract must still be answerable: {actions:?}")
        });
        let answered = driver.on_local_event(LocalEvent::AnswerCreated {
            sdp: "v=0\r\n".into(),
            epoch,
        });
        assert!(answered
            .iter()
            .any(|action| matches!(action, SignalingAction::SendAnswer { .. })));
        offers += 1;
    }
    assert!(offers > 0, "the previous pack offered nothing to negotiate");

    // The codecs, from the normalized signatures the wire parser produced — not from a text scan.
    let codecs_in = |pack: &str| -> BTreeSet<String> {
        let signatures = read_json(fixture_root(pack).join("sdp/signatures.json"));
        let mut names = BTreeSet::new();
        for signature in object(&signatures["cases"], "signature cases").values() {
            for media in array(&signature["media"], "media") {
                for codec in object(&media["codecs"], "codecs").values() {
                    if let Some(name) = codec["name"].as_str() {
                        names.insert(name.to_ascii_uppercase());
                    }
                }
            }
        }
        names
    };

    let previous = codecs_in(LEGACY);
    let current = codecs_in(CURRENT);
    assert!(
        previous.contains("H264"),
        "the previous contract's baseline codec is missing: {previous:?}"
    );
    assert!(
        previous.is_subset(&current),
        "the boundary is additive: the previous pack must not carry a codec the current one \
         dropped ({:?})",
        previous.difference(&current).collect::<Vec<_>>()
    );
    assert!(
        !current.difference(&previous).collect::<Vec<_>>().is_empty(),
        "the current pack added no codec, so there is no additive boundary to preserve"
    );

    // And the additions the manifest's `previous_compatible` link is *about*: the current contract
    // gained per-server ICE configuration and the takeover close code, and the previous one is
    // legitimately without them.
    let previous_control = read_json(previous_root.join("control.json"));
    let current_control = read_json(fixture_root(CURRENT).join("control.json"));
    assert!(previous_control["signaling_coordinates"][0]["value"]
        .get("ice_servers")
        .is_none());
    assert!(current_control["signaling_coordinates"][0]["value"]
        .get("ice_servers")
        .is_some());
    assert!(previous_control["websocket_close_codes"]
        .get("4410")
        .is_none());

    // 4410 is terminal for this client: the current driver must classify it, and a client built
    // before it existed falls into its unrecognised-code handling rather than reconnecting.
    let mut driver = SignalingDriver::new();
    assert_eq!(driver.on_ws_close(4410), CloseCode::TakenOver);
    assert!(!CloseCode::TakenOver.is_graceful());
}

/// The pack for the release Photon pinned before this one still negotiates against today's client,
/// and differs from the current pack in exactly the way its manifest says: it predates the error
/// `code`, and has none of the takeover outcomes the current pack carries.
#[test]
fn the_previous_pack_still_negotiates_against_todays_client() {
    let previous_root = fixture_root(PREVIOUS);
    let signaling = read_json(previous_root.join("signaling.json"));
    let mut offers = 0_usize;
    for template in array(&signaling["frames"], "frames") {
        if template["direction"].as_str() == Some("client_to_host")
            || template["value"]["type"] != "offer"
        {
            continue;
        }
        let mut driver = SignalingDriver::for_pc(pc_of_template(&template["value"]));
        let actions = drive(&mut driver, &previous_root, &template["value"]);
        assert!(
            create_answer_epoch(&actions).is_some(),
            "an offer from the previous release must still be answerable: {actions:?}"
        );
        offers += 1;
    }
    assert!(offers > 0, "the previous pack offered nothing to negotiate");

    // The previous release already had `4410` and per-server ICE configuration.
    let control = read_json(previous_root.join("control.json"));
    assert!(control["websocket_close_codes"].get("4410").is_some());
    assert!(control["signaling_coordinates"][0]["value"]
        .get("ice_servers")
        .is_some());
}
