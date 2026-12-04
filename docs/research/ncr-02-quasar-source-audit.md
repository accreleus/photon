# NCR-02 Quasar source audit

Date: 2026-09-02
Scope: read-only audit of the local public Quasar source; no rig, session, database, or remote
state was touched.

## Provenance and citation convention

The audited Quasar checkout was `develop` at
`471b6c59348a23bfc4cc70d65a05345d3ad4f8e9`. Its `protocol/` submodule was
`quasar-protocol` at `14bc4283af0e7ce15e8089de7353d97a5574c069`, the same revision Photon pins after
NCR-01. In citations, `Q:` means `/Users/dev/code/quasar_development/quasar/`; `P:` means
the Photon worktree containing this report.

Quasar explicitly identifies `protocol/signaling.md`, `protocol/input.md`, and the control/agent
contracts as frozen interfaces, and identifies the protocol submodule as their canonical home.
That makes the contract the normative source, with Quasar implementation and tests serving as
conformance evidence rather than a second protocol. [Q: `CLAUDE.md:27-35`]

## Executive conclusion

NCR-02 is useful, but its current scope is too broad and puts the sources in the wrong order.
Almost all client-visible behavior is already defined normatively in `quasar-protocol` and pinned
by deterministic Quasar tests. Photon should derive its replay fixtures from those sources and
complete NCR-02 without a rig dependency. The rigs are still needed to validate the
runtime-generated part of the offer and the deployed capability set—semantic SDP, ICE
candidates/path establishment, effective encoder/plugin/profile, and the absence of renegotiation
across a real hardware pipeline swap—but that evidence belongs in NCR-04/NCR-05, once the reusable
native candidate harness exists.

The current requirement to capture exact coordinates and offers for every enabled product profile,
with every lifecycle combination, on both rigs would create a large, secret-prone, unstable corpus
without adding proportional compatibility coverage. Product profiles are not wire equivalence
classes. Raw SDP and ICE contain per-run values and should not be golden-tested byte for byte.

The H.264-only inconsistency is also resolved by source: it is stale text in
`protocol/native-client.md`, not a current Quasar wire or implementation constraint. Current
contracts and tests support a single resolved stream codec from `h264 | h265 | av1`; a particular
deployment may expose only a subset because rungs are configured and clamped by host and device
capabilities.

## 1. Behavior already normative in `quasar-protocol`

### Signaling roles, messages, and topology

The contract fully specifies that Quasar is the offerer and Photon is the answerer; signaling is
one JSON object per WebSocket text frame, while media and input flow peer-to-peer after ICE.
The message vocabulary and field shapes are `offer`, `answer`, trickled `ice`, optional diagnostic
`error`/`bye`, and `restart_ice`. [Q: `protocol/signaling.md:1-20`,
`protocol/signaling.md:30-48`, `protocol/signaling.md:163-180`,
`protocol/signaling.md:197-212`]

The optional `pc` field, its absent-means-video compatibility rule, the separate video/audio peer
connections, and placement of the `input` DataChannel on video are normative. Audio-disabled
sessions have no audio peer connection. [Q: `protocol/signaling.md:50-83`]

Microphone negotiation is also normative: a granted session's first and only audio offer contains
the existing host-sendonly Opus m-line plus a host-recvonly Opus 48 kHz m-line; the client answers
the latter as sendonly and later mutes or replaces its track without signaling or renegotiation.
[Q: `protocol/signaling.md:85-107`]

### Authentication, reconnection, takeover, and swap

The control-plane WebSocket endpoint, single-use token model, raw inner-message relay, 60-second
default token lifetime, fresh-token reconnect, and the set of reconnectable session states are
specified. [Q: `protocol/signaling.md:116-161`, `protocol/signaling.md:182-195`]

Recovery has two normative paths: `restart_ice` per peer connection while signaling survives, or a
new token/socket/peer-connection attachment for signaling/peer loss. The application and scheduler
session remain the same. [Q: `protocol/signaling.md:197-212`]

Close codes are fixed: 4401 invalid/expired/used token, 4404 terminal/not found, 4409 not assigned,
4410 taken over, and 4500 relay unavailable. Takeover is last-attach-wins and 4410 is terminal for
the displaced client; it must not automatically reattach. [Q: `protocol/signaling.md:214-230`]

Application swap is explicitly signaling-silent: no new offer, answer, ICE restart, or DataChannel;
the existing peer connections and tracks continue while the source changes behind the encoder.
[Q: `protocol/signaling.md:123-132`]

### Signaling coordinates and launch decisions

The launch/reconnect response already defines `url`, single-use `token`, expiry, and
`ice_servers`; ICE servers are coordinates used when constructing both peer connections, not
signaling messages. [Q: `protocol/signaling.md:22-28`; Q: `protocol/control-api.md:2786-2855`]

Codec selection is server-side. The agent receives one optional resolved codec whose current wire
vocabulary is `h264 | h265 | av1`; absent means H.264. It must not silently substitute a different
codec. The canonical OpenAPI schema carries the same three-value enum. [Q:
`protocol/agent-api.md:862-873`; Q: `protocol/openapi.yaml:3200-3209`]

The current rung resolver walks configured rungs, clamps against host encoder capability, the
client decode probe and failure history, and retains an H.264 floor. Thus “supported by the
protocol,” “advertised by a host,” and “enabled in this deployment's launch-profile catalog” are
three different facts. The default catalog nevertheless contains AV1-preferred chains, HEVC
fallbacks, and H.264 floors across its seeded tiers, further confirming that the H.264-only native
client prose is stale rather than an unresolved product policy. [Q:
`protocol/control-api.md:2987-3013`; Q:
`control-plane/migrations/0046_default_profile_catalog.up.sql:1-13`; Q:
`control-plane/migrations/0046_default_profile_catalog.up.sql:65-154`]

The mic launch request/grant behavior is similarly complete: a request is optional, the instance
gate may leave it ungranted without failing launch, and the session response reports the granted
state. [Q: `protocol/control-api.md:3031-3055`]

### Input and latency messages

The DataChannel label, JSON encoding, reliable+ordered default, optional legacy transport, input
coordinate/code conventions, forward-compatible unknown fields, and every input message shape are
normative. [Q: `protocol/input.md:1-28`]

Relative-mouse instrumentation and ping/pong clock synchronization are also specified, including
the timestamp domains and offset calculation. [Q: `protocol/input.md:30-54`]

## 2. Behavior deterministically established by Quasar source and tests

The following should become source-derived Photon fixtures or ordinary deterministic tests. It does
not need to be rediscovered on each GPU rig.

| Behavior | Deterministic Quasar evidence |
|---|---|
| Signaling JSON encoding | Rust wire types serialize/parse every message, optional `pc`, camel-case ICE fields, `restart_ice`, and `bye`, with exact-shape unit tests. [Q: `node-agent/src/session/signaling.rs:24-106`, `node-agent/src/session/signaling.rs:108-207`] |
| Token semantics | Token lookup is hash-based and atomically consumes a row under `FOR UPDATE`; only assigned/starting/running sessions can mint a replacement. [Q: `control-plane/internal/session/signaling_store.go:14-107`; Q: `control-plane/internal/session/token.go:11-36`] |
| Coordinates | Launch and reconnect use the same builder; it always emits an `ice_servers` array and derives `ws`/`wss` from the request/proxy origin. Tests pin empty and configured forms. [Q: `control-plane/internal/session/handler.go:246-270`, `control-plane/internal/session/handler.go:505-552`, `control-plane/internal/session/handler.go:795-826`; Q: `control-plane/internal/session/ice_servers_test.go:22-94`] |
| Relay and close behavior | The handler validates frames, consumes the token, transparently pumps raw inner JSON, maps failures to fixed close codes, and closes a displaced connection with 4410. [Q: `control-plane/internal/signal/handler.go:1-21`, `control-plane/internal/signal/handler.go:209-279`, `control-plane/internal/signal/handler.go:335-389`] |
| Takeover | A DB-backed test opens two independently authorized sockets and asserts that the incumbent receives 4410, distinct from all other application codes. [Q: `control-plane/internal/signal/takeover_test.go:14-85`] |
| ICE-restart interleaving | The relay tracks outstanding offers per PC, suppresses only the first redundant restart for that PC, and reopens the restart path after an answer. Unit and DB-backed tests pin buffered-offer, established-session, and per-PC behavior. [Q: `control-plane/internal/signal/negotiation.go:5-94`; Q: `control-plane/internal/signal/negotiation_test.go:35-92`; Q: `control-plane/internal/signal/restart_ice_test.go:92-158`, `control-plane/internal/signal/restart_ice_test.go:241-303`] |
| Offer construction | Each webrtcbin has a one-offer guard; explicit ICE restart uses `ice-restart=true`; transmitted SDP gets deterministic `level-asymmetry-allowed=1` and `rtx-time=125` additions. [Q: `node-agent/src/session/pipeline/webrtc.rs:25-142`] |
| PC routing | Inbound messages route by `pc`, absent means video, and audio-addressed messages on an audio-disabled session are dropped rather than retargeted to video. [Q: `node-agent/src/session/server.rs:193-312`, `node-agent/src/session/server.rs:315-350`, `node-agent/src/session/server.rs:504-537`] |
| Input channel mode | The agent constructs `input` before the only offer; default properties are `ordered=true`, while legacy is unordered with zero retransmits. [Q: `node-agent/src/session/pipeline.rs:105-126`, `node-agent/src/session/pipeline.rs:1004-1048`] |
| Input message parsing | The Rust enum and tests pin all six input event shapes and optional mouse instrumentation. [Q: `node-agent/src/session/input.rs:29-75`, `node-agent/src/session/input.rs:427-471`] |
| Ping/pong | The input channel recognizes `ping`, returns a same-channel `pong`, and otherwise sends the message to input handling. [Q: `node-agent/src/session/pipeline/webrtc.rs:684-736`] |
| Codec choice | DB-backed tests pin H.264 default/legacy omission, HEVC resolution, host fallback, explicit AV1 selection, and unsupported-host failure. [Q: `control-plane/internal/session/codec_db_test.go:100-169`, `control-plane/internal/session/codec_db_test.go:263-307`] |
| RTP codec chain | The builder deterministically selects H.264/H.265/AV1 caps, parser, payloader and payload 96; H.265 is pinned to non-aggregating mode. [Q: `node-agent/src/session/pipeline/codec_chain.rs:1-88`] |
| Microphone SDP semantics | The agent adds a recvonly Opus/48 kHz/two-channel/PT-111 transceiver before the first offer. Unit tests pin the caps; web-client tests pin selection of the matching mic m-line and the no-mic form. [Q: `node-agent/src/session/pipeline/mic_branch.rs:1-109`, `node-agent/src/session/pipeline/mic_branch.rs:325-378`; Q: `web/src/webrtc/micTransceiver.test.ts:14-86`] |
| Reference answerer behavior | The web client routes absent `pc` to video, lazily creates audio with identical ICE servers, answers offers, sends trickle candidates, claims the mic m-line before answering, and uses `replaceTrack` without renegotiation. [Q: `web/src/webrtc/session.ts:75-125`, `web/src/webrtc/session.ts:176-275`, `web/src/webrtc/session.ts:281-324`] |
| Swap invariants | The encode pipeline and WebRTC objects are persistent; only `interpipesrc.listen-to` changes, with renegotiation disabled. The swap implementation releases input, resets per-app input state, and repoints that one property. [Q: `node-agent/src/session/pipeline.rs:555-568`, `node-agent/src/session/pipeline.rs:635-725`; Q: `node-agent/src/session/runner.rs:3420-3431`, `node-agent/src/session/runner.rs:3602-3637`] |

### Two source/contract inconsistencies to resolve as documentation work

1. `protocol/native-client.md` still calls HEVC/AV1 placeholders and says H.264 is the only
   launchable codec. [Q: `protocol/native-client.md:41-56`,
   `protocol/native-client.md:175-201`] Current control/agent contracts and implementation tests
   contradict that old statement: all three wire codecs are implemented. This is stale documentation,
   although an individual catalog may still be configured H.264-only. Tracked as
   [quasar-protocol#16](https://github.com/accreleus/quasar-protocol/issues/16).
2. The signaling contract says a replacement attachment causes fresh offers, and `agent-api.md`
   describes an attachment notice. [Q: `protocol/signaling.md:205-208`;
   Q: `protocol/agent-api.md:1390-1392`] The implementation instead relies on the reconnecting
   client sending `restart_ice` for video and audio when its new socket opens; tests call it the only
   mechanism that produces fresh offers for an established pipeline. [Q:
   `web/src/webrtc/session.ts:176-186`; Q:
   `control-plane/internal/signal/restart_ice_test.go:241-265`] Photon should implement the tested
   behavior now, and Quasar Protocol should clarify the prose through its sign-off process rather
   than Photon inventing an attachment-notice assumption. Tracked as
   [quasar-protocol#17](https://github.com/accreleus/quasar-protocol/issues/17).

## 3. What genuinely remains runtime/deployment-generated

These are the appropriate targets for bounded aux-infra/lab-host conformance runs:

- **The actual offer SDP.** `webrtcbin` generates session identifiers, ICE credentials, DTLS
  fingerprints, bundle/mid ordering, and codec details from the live GStreamer object graph. Quasar
  then munges only two families of fmtp lines before sending it. [Q:
  `node-agent/src/session/pipeline/webrtc.rs:57-142`]
- **ICE candidates and connectivity.** Candidate address, protocol, priority, type, related
  address, mDNS name, and selected path depend on libnice, host interfaces, container NSS, and
  configured STUN/TURN. The repository's own WebRTC notes document that `.local` behavior is a
  container/deployment property. [Q: `.claude/rules/webrtc-testing.md:10-14`]
- **The deployed codec set and effective encoder.** A host advertises only codecs for which its
  effective encoder and RTP payloader exist. Catalog rungs and device probes then determine what a
  player may launch. Source proves the algorithm, but only each running rig can prove its current
  plugins, GPU path, settings, and database catalog. The Vulkan image currently pins GStreamer
  1.28.4, but it builds a patched source tree and separately pins plugins/interpipe, so the version
  number alone is not an adequate wire-conformance identity. [Q:
  `deploy/Dockerfile.vulkan:103-112`; Q: `deploy/Dockerfile.vulkan:311-321`]
- **Codec/profile/level SDP semantics.** The source pins H.265 Main and provides no AV1 profile
  caps, while H.264 profile and level flow from negotiated encoder caps into SDP. The precise live
  fmtp/extmap/feedback set also varies with ABR/FEC configuration and installed GStreamer. [Q:
  `node-agent/src/session/pipeline/caps.rs:14-30`,
  `node-agent/src/session/pipeline/codec_chain.rs:34-81`; Q:
  `node-agent/src/session/pipeline/webrtc.rs:323-330`]
- **Real end-to-end acceptance.** A native answer must apply successfully, both peer connections
  must reach ICE connected, media must flow, and the offered DataChannel must open with the expected
  properties. Source fixtures cannot prove network reachability or client-engine interop.
- **Hardware-pipeline swap continuity.** Source makes no-renegotiation an invariant, but one
  representative swap per effective encoder family should confirm that the deployed interpipe
  stack emits no new signaling and continues media/input. The existing harness convention already
  treats a single peer held across changes and exactly one initial offer as the correct proof shape.
  [Q: `scripts/harness/peer-driver.mjs:22-45`]

Raw runtime artifacts are evidence, not canonical goldens. They must be normalized before entering
the repository: redact tokens, TURN credentials, host addresses, ICE username fragments/passwords,
DTLS fingerprints, candidate foundations/ports, session IDs, timestamps, and other per-run values.
Quasar's own harness redacts TURN credentials because retained evidence otherwise leaks them.
[Q: `scripts/harness/peer-driver.mjs:116-139`]

## 4. Assessment of Photon issue #54 and the spec sequence

The high-level sequence remains sound: establish contract/conformance fixtures before allowing a
media candidate to define assumptions. [P: `docs/spec/native-client-architecture-reset.md:18-28`,
`docs/spec/native-client-architecture-reset.md:270-282`]

The testing scope is overbroad in four ways:

1. **“Exact offers” is the wrong golden.** The spec asks for exact offers and coordinates from
   both rigs. [P: `docs/spec/native-client-architecture-reset.md:217-219`] Exact raw SDP/ICE is
   intentionally per-run. Tests should compare a normalized semantic projection, while retaining
   the raw capture only as redacted run evidence.
2. **“Every enabled codec/profile” uses the wrong equivalence class.** Multiple product profiles
   can resolve to the same codec/profile/level and identical signaling semantics. Conversely,
   settings such as mic, audio-disabled, FEC, and ICE-server configuration can change the offer
   without changing the product profile. Capture unique **wire signatures**, not the Cartesian
   product of catalog profile names, rigs, and lifecycle operations.
3. **Lifecycle behavior should not be rig-captured exhaustively.** Token reuse, close codes,
   takeover, buffered-offer suppression, reconnect minting, and input serialization already have
   deterministic boundaries. Replaying those source-derived fixtures against both candidate
   engines is valuable; repeating every control-plane test on two GPUs is not.
4. **The issue lacks normalization/security and compatibility provenance.** The architecture asks
   for current and previous compatible transcript fixtures. [P:
   `docs/spec/native-client-architecture-reset.md:169-171`,
   `docs/spec/native-client-architecture-reset.md:207-209`] Issue #54 should state how the previous
   revision is selected, how volatile SDP is normalized, and which secrets are forbidden.

The issue should therefore be retitled from “Freeze Quasar's observed native-client wire” to
“Derive Photon wire fixtures from canonical Quasar sources.” It should remain before the media
bake-off as an offline contract gate. Deployed SDP/ICE conformance should move to NCR-04/NCR-05,
where it can be exercised through the same native harness and candidate adapters that production
decisions will use.

## 5. Recommended narrower NCR-02 scope

### Deliverable A — source-derived contract fixture pack

Create a versioned fixture root, for example `fixtures/quasar-wire/<protocol-revision>/`, with:

- `manifest.json`: fixture schema version, Quasar Protocol revision, source Quasar revision,
  compatibility class (`current` or named previous revision), and source file/test references;
- `control/`: launch coordinates with empty and populated-but-redacted ICE servers, reconnect
  coordinates, terminal reconnect error, and the five WebSocket close outcomes;
- `signaling/`: initial video, initial audio/no-mic, audio/mic, trickle ICE, per-PC ICE restart,
  buffered-offer suppression, reattach, takeover, diagnostics, and the absent-`pc` compatibility
  form;
- `input/`: channel descriptor plus golden messages for relative/absolute mouse, buttons, scroll,
  key, gamepad, instrumented mouse, ping, and pong;
- `sdp/expected/`: semantic expectations rather than raw bytes—media kinds/directions, mids and
  bundle membership, codec/clock/payload, H.264 profile-level behavior, RTX/FEC feedback and
  extensions, Opus sendonly, optional Opus recvonly mic, and application/DataChannel section;
- `invariants/`: state assertions that are not naturally transcripts, especially “4410 is terminal”
  and “swap produces no signaling and preserves the same active media objects.”

Fixture consumers should parse JSON/SDP and compare structured values. They should not compare
JSON key order, candidate order, SDP session lines, fingerprints, credentials, or addresses.

### Handoff to NCR-04/NCR-05 — a small runtime conformance matrix

Do not build a throwaway capture peer in NCR-02. NCR-04/NCR-05 should run read-only discovery first
on aux-infra and lab-host through the reusable native harness: record Quasar revision, protocol revision,
GStreamer/libnice version, advertised host codecs, effective encoder factory per codec, enabled
launch-profile rungs, audio/mic/FEC/input-channel settings, and ICE-server presence with credentials
redacted.

Then run only these live cells, stopping every created session:

1. **Baseline on both rigs:** H.264 constrained-baseline, audio, no mic, reliable+ordered input;
   validate normalized video/audio offers, trickle ICE, answer application, both tracks, DataChannel,
   ping/pong, and clean teardown.
2. **Distinct video wire signatures:** each additional codec/H.264 profile/level actually advertised
   by a rig. Duplicate a signature across both rigs only when the effective encoder family differs
   (for example AMD VA versus NVIDIA Vulkan/NVENC), because that is the source of meaningful
   cross-rig variation. Do not repeat it for every catalog alias resolving to the same signature.
3. **Mic once per audio-stack build:** one granted session validates the second recvonly Opus
   m-line and a sendonly answer. Repeat on the second rig only if its deployed audio/GStreamer build
   differs.
4. **Recovery once per network topology:** validate video and audio ICE restart, new-token reattach,
   and 4410 takeover. These are conformance checks against the deterministic fixture, not fixture
   discovery.
5. **Swap once per effective encoder family:** keep one peer attached, perform one source swap,
   assert continuous media/input and zero additional signaling frames/offers.

Do not capture every profile at every resolution unless semantic SDP normalization shows that the
profile produces a previously unseen codec/profile/level/extension signature.

### Deliverable C — documented discrepancies, not accidental compatibility

Record any source/rig mismatch as a Quasar or Quasar Protocol issue. Do not update Photon fixtures
to bless an unexplained deployment quirk. In particular:

- correct the stale H.264-only statements in `protocol/native-client.md`;
- clarify that established-session reattach currently requires client `restart_ice` requests per
  existing peer connection;
- make the compatibility baseline an explicit prior protocol revision, selected by a documented
  additive-compatibility rule rather than “whatever an old rig happened to emit.”

## Proposed replacement acceptance criteria for issue #54

- [ ] Source-derived, versioned fixtures cover all normative control, signaling, input, recovery,
  takeover, mic/no-mic, audio-disabled, and swap invariants for the current protocol revision.
- [ ] A named previous compatible protocol revision has a retained fixture pack; the selection and
  expected additive differences are documented.
- [ ] SDP comparison uses a documented semantic normalizer and excludes/redacts all per-run values,
  tokens, TURN credentials, fingerprints, and network addresses.
- [ ] A source-derived wire-signature matrix covers H.264, H.265, AV1, audio/mic/no-mic,
  audio-disabled, ABR/FEC extension variants, and the reliable/ordered input channel without
  multiplying fixtures by product profile or GPU rig.
- [ ] The stale H.264-only native-client text and the reattach-prose discrepancy are corrected or
  tracked as explicit Quasar Protocol issues; neither is encoded as an undocumented Photon quirk.
- [ ] Fixture generation and replay are deterministic, require no GPU or live network, and identify
  the exact Quasar and Quasar Protocol source revisions from which they were derived.
- [ ] NCR-04/NCR-05 receive the compact live-conformance matrix above as acceptance criteria; live
  evidence remains separate from canonical fixtures, and every session those tickets create is
  stopped.

This preserves NCR-02's real purpose—prevent either media engine from defining the wire by
accident—while turning it from a reverse-engineering campaign into a bounded, offline
source-conformance gate and avoiding a disposable capture implementation before the real harness.
