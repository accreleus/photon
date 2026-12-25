# Quasar wire fixtures

Three deterministic compatibility packs — not recordings from a live server. `git-597b704/` is
Photon's current contract (amendment 118; the wire it carries is unchanged since amendment 96, so
the pack moved from `git-730d128`, `git-0914984` and `git-8f35715` by rename only) and is re-derived
against the Quasar revision recorded in its manifest; `git-ab2f4ac/` is the previous protocol
release (amendment 69, what Quasar 0.6.3 speaks), kept so it stays tested after the pin moved; and
`p9-02/` is the older `legacy` release that defines the additive boundary (no `ice_servers`, no
microphone m-line, no `4410`, no H.265/AV1). Each pins its provenance in `manifest.json`. Only the
current pack is checked against today's documents; the older two are frozen records. The pack before
`git-ab2f4ac` (`git-7b61258`, amendment 34) was retired with the move to `git-730d128`: the README's
model is one current, one previous and one legacy pack, and that server generation predates Quasar
0.6.

The harness evidence label `previous` (`FixturePack::Previous`) now means `git-ab2f4ac`; the old
`p9-02` pack is `legacy` (`FixturePack::Legacy`).

## What is derived, and what is typed by hand

The README used to call these "source-derived" while every byte of them was hand-typed from the
protocol documents. That is a claim nobody could check: a fixture asserting
`{"t":"pong","id":N,"ts":M}` was only ever as true as the person who typed it, and it stayed true
only until the agent changed. `scripts/check/derive-wire-fixtures.py` closes the gap for everything that
has a machine-readable source, and each `manifest.json` records the split under `provenance`.

**Derived** — re-read from the sources on every run of `scripts/check/check-wire-fixtures.sh`, and a
mismatch in either direction fails:

| Fixture content | Source |
|---|---|
| `signaling.json` frame shapes | `protocol/signaling.md` §Messages and the `pc` amendment |
| `control.json` close codes | `protocol/signaling.md` §WebSocket close codes |
| `control.json` coordinate fields | `protocol/openapi.yaml`, `SignalingCoords` |
| `input.json` messages | `protocol/input.md` §Messages and §T7 |
| `input.json` channel | `node-agent/src/session/pipeline.rs`, `input_data_channel_init` |
| `input.json` agent-shaped `pong` | `node-agent/src/session/pipeline/webrtc.rs`, the DataChannel handler |

**Hand-authored** — `sdp/*.sdp`, marked `hand_authored: true` in each manifest. There is no
machine-readable source for an SDP body: `signaling.md` describes the message envelope, not the
media sections inside it, and the agent builds its SDP through GStreamer at runtime. They are
synthetic and secret-free; they represent semantics constructed by Quasar's pipeline source and are
not claimed to reproduce GStreamer's volatile line ordering or values. The checked-in normalized
JSON in `sdp/signatures.json` is the golden, regenerated through the same Rust normalizer by the
check script.

One derived disagreement is deliberately preserved rather than resolved: `input.md` §T7 shows the
host echoing `tc` on a `pong`, and the agent sends `{"t","id","ts"}` without it. Both shapes are in
`input.json`, because a client has to tolerate both, and the discrepancy is filed under
`upstream_discrepancies` in the manifest.

## Running the checks

```sh
scripts/check/check-wire-fixtures.sh                    # everything below, offline
scripts/check/derive-wire-fixtures.py --check           # just the source-derivation diff
QUASAR_SOURCE_ROOT=/path/to/quasar scripts/check/derive-wire-fixtures.py --check
```

The Quasar checkout is not vendored here. When it is absent — the normal case in CI — the
derivation step reports `SKIPPED` rather than failing: a missing source cannot prove drift either
way, and a gate that fails on every machine without a second checkout is one people learn to
ignore. Point it at a checkout with `--quasar-root` or `QUASAR_SOURCE_ROOT`; a git worktree's
parent directory is usually not where the sibling repository lives, which is why the environment
variable exists.

## How the packs are exercised

Decoding a fixture proves its shape and nothing else. Every frame is therefore **dispatched**:

- `core/tests/wire_fixtures.rs` feeds every host frame to a real `SignalingDriver` and asserts the
  actions it returns, replays the recovery sequences through it, and classifies every close code
  through `on_ws_close`.
- `core/tests/player_policy.rs` drives every close code and every input message through the real
  `Player`, to a playback phase and to the engine.
- `harness/tests/fake_shell_flow.rs` walks one whole session — sign-in through stop — over the real
  `Player` and the harness's `FakeCandidate`.

The additive boundary between the packs is asserted as **behaviour**: the previous pack's offers
must still negotiate against today's driver, and the codec difference is read out of the parsed
signatures rather than by grepping the JSON text for `"H265"`.

`signaling.json` uses `sdp_fixture` only as an on-disk indirection. Replay resolves it to the
referenced text under the canonical `sdp` key, decodes a `SignalingFrame`, and proves the decoded
frame serializes back to that canonical wire object. `sdp_fixture` is never a Quasar wire field.

## Transcripts

`fixtures/transcripts/` holds the multi-step scenarios, each consumed twice:

| Scenario | File | Consumers |
|---|---|---|
| Re-offers (restart_ice, replaced transport, superseded offer) | `repeated-offers.json` | fake engine (`core/tests/repeated_offers.rs`), GStreamer engine, policy (`player_policy.rs`, `p06_020_*`) |
| In-place re-attach without `restart_ice`, and re-attach with it | `signaling-reattach.json` | policy (`p06_013_*`), scripted engine (`core/tests/scripted_engine_transcripts.rs`) |
| `4410` takeover, and each error code (`taken_over`, `takeover_abandoned`, `takeover_rate_limited`, unknown) | `signaling-takeover.json` | policy (`p06_014_*`), scripted engine (`scripted_engine_transcripts.rs`) |

The scripted engine checks close classification, the code the engine puts on the wire, socket
state and offer-epoch fencing; whether and when to send `restart_ice` is a policy decision and is
asserted only by the policy suite.

## Never add

A signaling token, TURN credential, ICE username fragment or password, DTLS fingerprint, candidate
address, session ID, or raw live offer.
