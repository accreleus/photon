# Phase 1 — autonomous execution decisions log

> **SUPERSEDED** — predates the native client architecture reset (2026-09-02). See [native-client-architecture-reset.md](native-client-architecture-reset.md) for the current architecture and plan.

Working branch: `docs/native-client-spec-kickoff`. Phase 1 per `native-client-spec.md` §8:
**`pc` audio + runtime-verified audio + quasar-client#9 hygiene.** Executed autonomously; this
log records every non-obvious decision for later human + Fable review.

**Environment note:** this machine builds both the default core and the `media-macos` feature
(libwebrtc links, `cargo build --features media-macos` exits 0). But it has **no audio hardware I
can listen on**, so the spec's "a human hears game audio" acceptance criterion stays **OPEN for the
user** — I verify everything mechanically reachable (compiles, unit tests, harness assertion, code
structure) and flag the listen-test as the one manual gate.

---

## D1 — quasar-client#9: `(503, None) → NoHostAvailable` masking removed
**File:** `core/src/control/error.rs`
**Decision:** dropped the `(503, None) => Some(NoHostAvailable)` arm from `LaunchError::from_response`.
A coded-less 503 (gateway/infra/reverse-proxy) now returns `None` and falls through to
`ApiError::Server { status: 503, .. }`, preserving the raw status instead of laundering it into the
specific retryable admission condition.
**Why:** #9 — masking a generic outage as `no_host_available` tells the client to retry a
fleet-scheduling condition when the real failure is infrastructure. The contract distinguishes them
by `error.code`; absence of a code means "not an admission rejection."
**Tests:** added `error.rs` test module — coded rejections still map; bare `(503,None)`/`(409,None)`
fall through; unrecognized codes fall through. (+3 tests, 63→66.)
**Risk:** low. `Client::launch` already routes `None` from `from_response` into the generic decode
path, which yields `ApiError::Server` for a non-2xx.

## D2 — quasar-client#9: dead `base_url` removed from `ClientConfig`
**File:** `core/src/control/mod.rs`
**Decision:** removed the `base_url` field entirely (not wired it up). `ClientConfig::new()` now
takes no args; added `with_version_handshake(bool)` builder. `ClientConfig` derives `Default`.
**Why:** `base_url` was set but never read — `Client::send` builds requests from `path` alone and
the injected `HttpTransport` owns URL resolution (the harness's reqwest client already hardcodes its
base). Wiring `base_url` into `ClientConfig` would mislead the future P9-05 reqwest transport into
thinking the core resolves URLs; the transport must own the base. Removing is the honest fix.
**Alternative rejected:** keep `base_url` and have `Client` prepend it. Rejected because it would
duplicate URL policy across the core and the transport and break the "core is networking-free" seam.
**Blast radius:** `Client`/`ClientConfig` are **test-only today** — no production code constructs
them (harness rolls its own reqwest client; ffi only maps the `LaunchError` enum). Updated 8 test
callsites. When the real reqwest transport lands (P9-05), it carries the base URL itself.
**Tests:** existing 66 green; handshake test rewritten to the builder form.

## D3 — `pc` audio-PC negotiation lifted into the pure, tested signaling layer
**Files:** `core/src/signaling.rs` (+`core/src/media_macos/mod.rs` routing call site)
**Decision:** modelled the #304 separate audio/video PeerConnection as a **routing/envelope
concern** in the pure layer, not as a field baked into every `SignalingMessage`/`SignalingAction`.
Added:
- `PeerConnectionId { Video, Audio }` (serde lowercase; `Video` default so `pc`-absent ⇒ video,
  wire stays byte-identical to the pre-#304 shape).
- `peer_connection_of(Option<&str>) -> PeerConnectionId` — the routing helper (absent/"video"/
  unknown ⇒ Video; "audio" ⇒ Audio). JSON-free so the pure layer keeps no serde-value dependency.
- `SignalingDriver::for_pc(id)` + `pc()`; `new()` unchanged (= Video, back-compat).
**Why this shape:** the SDP handshake is identical for both PCs, so the existing, trusted
single-PC answerer FSM drives each PC unchanged — the caller runs **one driver per PeerConnection**
and routes by `pc`. This is exactly why an audio offer no longer trips the video driver's
single-offer guard (they're separate drivers). Baking `pc` into `SignalingMessage`/`SignalingAction`
was rejected: it would break every existing callsite and ripple a new field into `execute_action`
in the runtime-untestable macOS loop for no semantic gain.
**Tests (+4, 66→70):** dual-driver audio-offer-after-video-offer answers cleanly (no protocol
error); second offer *within* one PC still violates; routing defaults; wire helpers. This satisfies
the Phase-1 acceptance "audio-PC handshake covered by `cargo test --workspace`."
**Impure adoption (partial, safe):** the live `media_macos` loop now makes its route decision via
the tested `peer_connection_of` helper instead of a raw `== Some("audio")` string check. Verified
by `cargo build --features media-macos` (exit 0).

## D4 — Deferred: full impure adoption of the audio `SignalingDriver` (device-gated)
**Decision:** did **not** rewrite the inline async `handle_audio_signal` sequencing
(`media_macos/mod.rs:745+`) onto a `SignalingDriver::for_pc(Audio)` actor.
**Why:** that path is real libwebrtc I/O I cannot runtime-verify in this environment (no audio
device, no live host). The pure FSM already models + tests the audio handshake (D3), so the
acceptance criterion is met without destabilising working, untestable code. Rewriting it blind
risks a regression I couldn't catch — against the "don't test around / don't churn untested live
code blind" rule.
**Follow-up for the human/Fable pass:** with a device + live host, retrofit `handle_audio_signal`
to drive the audio `SignalingDriver` (mirroring the video actor + `LocalEvent::AnswerCreated`
feedback), then delete the duplicated inline sequencing. Left a code comment at the call site
pointing here.

## D5 — BUG FOUND + FIXED: P9-09 harness broken under `--features media-macos`; added audio-presence assertion
**Discovered:** `cargo build -p quasar-harness --features media-macos` failed —
`run_session_loop` gained an `audio: Box<dyn AudioSink>` param but the harness call site
(`harness/src/main.rs:178`) still passed 3 args. The live acceptance harness did not compile. (The
default build hid it: the live-drive block is `#[cfg(all(target_os="macos", feature="media-macos"))]`.)
**Fix (aligned with Phase-1 "harness audio assertion"):** rather than silence the compile error with
a `NullAudioSink`, pass a new **`CountingAudioSink`** so audio presence becomes measurable:
- `core/src/media_macos/audio.rs`: `CountingAudioSink` + shared `AudioCounters` (`Arc<AtomicU64>`
  frames/samples) whose tallies survive the sink being moved into the transport. +2 unit tests.
- `harness/src/main.rs`: construct it, retain the counters, pass to `run_session_loop`; report
  `audio_frames`/`audio_samples`/`audio_required`.
- `--require-audio` flag (opt-in): zero audio frames ⇒ hard **FAIL** (`GateFailures.audio`), NOT
  subject to the shaped→WARN downgrade (audio absence is binary correctness). Advisory by default
  because bench streams may run `QUASAR_AUDIO_DISABLED=1`. Mirrors the repo's existing opt-in gate
  philosophy (present-σ, g2g).
**Why opt-in not always-on:** an always-on audio gate would false-FAIL every legitimately
audio-disabled bench run. `--require-audio` is the switch for the audio-verification acceptance run.
**Verified:** `cargo build -p quasar-harness --features media-macos` exit 0; `cargo test --workspace`
77 green; `cargo test -p quasar-client-core --features media-macos` 90 green; clippy clean both
feature configs; `cargo fmt --check` clean.
**Still OPEN for the human/Fable pass (device-gated):** run the harness against a live audio-enabled
host with `--require-audio` and confirm `audio_frames > 0` — and separately, actually *listen* to
confirm the `CoreAudioSink` produces audible output (the one criterion no automation here can meet).

---

## Phase 1 status summary (for the review pass)

| Item (spec §8 Phase 1) | State | Evidence |
|---|---|---|
| #9: `(503,None)` masking | ✅ done, tested | D1 |
| #9: dead `base_url` | ✅ done | D2 |
| `pc` audio-PC lifted into pure tested FSM | ✅ done, +4 tests | D3 |
| Impure audio-driver full adoption | ⏸ deferred (device-gated) | D4 |
| Session-builder collapse | ✅ n/a — shell path already forces real CoreAudio; only headless uses Null | ffi_media.rs:256 |
| Harness compiles + audio assertion | ✅ FIXED broken build + `--require-audio` | D5 |
| Shell mute/volume UI | ⏸ not done — Swift, unbuildable here | see note |
| **Human hears audio** | ⏸ OPEN — no audio device in this env | acceptance gate for you |

**Shell mute/volume (deferred):** the SwiftUI shell can't be built/verified in this environment
(no Xcode toolchain wired here), and audio has no FFI surface yet (`grep -i audio shells/` is empty).
Adding an unbuildable, unverifiable Swift UI blind would violate the "verify before claiming" rule.
Left for the shell-focused pass (Phase 3 also touches shell UX). The core now exposes the audio
plumbing (`AudioCounters`, best-effort `CoreAudioSink` with a fallback) it will bind to.
