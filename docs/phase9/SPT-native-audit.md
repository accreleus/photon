# Phase 0 audit — native client vs the Stream-Perf-Tuning milestone

> **SUPERSEDED** — predates the native client architecture reset (2026-09-02). See [../spec/native-client-architecture-reset.md](../spec/native-client-architecture-reset.md) for the current architecture and plan.

Read-only audit of `quasar-client` against the SPT-01..10 work + the native-client structural
advantages. Findings first, then a prioritized plan. **No code changed for this document.**

## TL;DR — the brief's architecture assumptions are partly stale; audit the real code (done)

The brief describes a "Rust / gstreamer-rs **webrtcbin** answerer" with a "**glimagesink**" present
path. **That is not this codebase.** The real macOS media path (P9-05/P9-06) is:

- **Transport:** LiveKit prebuilt **libwebrtc m137** (`libwebrtc` 0.3.37 safe bindings) answerer —
  `core/src/media_macos/mod.rs`. `str0m`/gstreamer were never adopted here.
- **Decode:** libwebrtc's built-in **VideoToolbox** HW decoder (the binding owns decode end-to-end;
  no `Decoder` trait, no FFmpeg — libwebrtc 0.3.37 exposes no `VideoDecoderFactory` injection).
- **Present:** a **real `CAMetalLayer` Metal sink** — `core/src/media_macos/metal_render.rs` (P9-06).
  The "#191 future Metal sink" fix is **already implemented**, not pending.
- **Control plane is split:** the live SwiftUI app does control-plane HTTP in **Swift**
  (`ControlClient.swift`); the Rust `core/src/control/` client is used by the **headless harness /
  playback binary**. They are **not** at parity — see (a) and (d).

Consequence: **P1 and P3 are mostly a "wire up the live Swift app" job** (the hard parts already
exist and were rig-validated headless), **P2 is mis-framed** (no `rtpjitterbuffer` exists; the Metal
fix already shipped), and there is an **unimplemented ticket P9-07** that overlaps P3/P4.

---

## (a) Session / SDP negotiation — H.264 profile

**The decode side already accepts High/Main.** `core/src/media_macos/sdp.rs::reconcile_h264_profile`
rewrites any offered full-High (`6400…`) or Main (`4d…`) `profile-level-id` to VideoToolbox's
advertised **Constrained-High** (`640c…`, level byte preserved) **before** `set_remote_description`,
so the m-line routes to VideoToolbox while the **unchanged** High/Main NAL bitstream decodes in HW.
Without this, full-High/Main offers fall back to software OpenH264 (constrained-baseline only) →
**0 decoded frames**. This is validated on both rigs (the P9-03 spike + the P9-09 harness).

**The gap is upstream of the munge: the live app never asks the server for High.**
- Headless (`harness/src/session.rs:203`, `core/src/bin/p9-05-playback.rs:150`): launch body is
  `{"app_id", "stream":{"h264_profile":"high"}}` (default `high`). ✅ requests High.
- **Live Swift app** (`ControlClient.swift:56` `launch(appId, profileId)`): body is
  `{"app_id", "profile_id"?}` — **never** sends `stream.h264_profile`. The quality picker
  (`AppDetailView.swift:12`) only chooses a named `profile_id` ("Auto"/"1080p60"/…). So the server
  emits its **default** profile (the browser floor, constrained-baseline) and the munge is a no-op.

`StreamSpec.h264_profile` already exists in the contract (request override + response) — **so
requesting High needs NO protocol change.**

**Server behavior confirmed via the indexed monorepo** (`control-plane/internal/session/launcher.go`
`LaunchByProfile`, `coordinator_types.go`):
- H.264 profile is resolved as `h264 = pickProfile(ov.H264Profile)` — **purely from the explicit
  `stream` override, with NO device-caps eligibility gate.** Empty override ⇒ the constrained-baseline
  floor (the catalog's `prof.H264Profile`, which already carries `high`/`main` on the upper rungs, is
  **deliberately force-downshifted** for "today's browser-only transport"). The code comment names the
  fix: *"A future native client (AS10-12) — or an explicit override here — can request the higher
  profile."* This is why the headless bins get High: they send the override.
- **Therefore P1 is NOT gated on P3** — the live Swift app gets High simply by sending
  `stream:{h264_profile:"high"}`.

**The real tension (decisive finding):** `StreamOverride.any()` is true if **any** override field —
including `h264_profile` alone — is set. Both **SPT-07 (probe envelope: safe_ceiling + playout0 bump)**
and **SPT-06 (cert-cap downgrade)** are gated on `!ov.any()`. So **using the override to get High
*disables* the SPT-07 envelope and the SPT-06 cert cap for that session.** On the current server you
cannot have both "client-requested High" and "the SPT-07 envelope" at once.

Two ways forward:
- **Path A (client-only, ships now, no server/contract change):** Swift sends `stream:{h264_profile}`.
  Immediate High on both rigs. **Cost:** that session forgoes SPT-07's safe_ceiling clamp + RTT
  playout0 bump and SPT-06's cert cap — acceptable on LAN/controlled rigs, risky on hostile networks.
  Exactly the headless harness's current behavior.
- **Path B (the correct convergence, needs a monorepo control-plane change — NOT a wire change):**
  teach `LaunchByProfile`'s profile path to emit the catalog's `prof.H264Profile` (High/Main) when the
  device-caps row marks the client a **native, high-eligible** device, instead of force-downshifting.
  No override ⇒ `ov.any()` stays false ⇒ SPT-07/SPT-06 still apply. **This is where P1 and P3 properly
  converge**, with P3's probe as the eligibility input. Escalate/coordinate in the monorepo; the
  `quasar-client` + `quasar-protocol` repos need no change for it.

## (b) Receive jitter buffer / playout

**There is no `rtpjitterbuffer`** — that is a GStreamer element and this client is libwebrtc.
`RtcConfiguration` (`mod.rs:274`) sets only `ice_servers`/`continual_gathering_policy`/
`ice_transport_type`; the answer is `AnswerOptions::default()`. **libwebrtc owns the jitter buffer
and playout internally, and LiveKit 0.3.37 exposes no knob** for playout-delay, target latency, or
jitter-buffer mode. So **P2 as written ("tune rtpjitterbuffer latency/mode") is not actionable on
this transport.** The real levers would be the `playout-delay` RTP header extension (min/max) or a
binding patch — neither is available in 0.3.37 today.

## (c) Present path / video sink

Already a **real GPU present** (`metal_render.rs`, P9-06): per frame it does CPU **YUV→BGRA**
(BT.709 limited-range) → `replaceRegion` into a `shared` staging `MTLTexture` → `MTLBlitCommandEncoder`
copy onto the `CAMetalDrawable` → `presentDrawable` + `commit`. The Swift shell owns only the
`NSView`/`CAMetalLayer` and hands it down by raw pointer (`MediaSession.attach_metal_layer`). The
`NullMetalSink` is the headless stand-in. The **documented next optimization** is a fragment-shader
YUV→RGB fast path (sample Y+UV textures) instead of the CPU convert. On-screen p95 measurement was
deferred to an operator Xcode run (`xcodebuild` absent in the build env).

## (d) Capability probe to `/v1/me/devices`

- **Typed client exists, unused by the app:** `core::control::Client::post_device_capabilities` +
  `DeviceReport` (`control/mod.rs:224`, `control/model.rs:200`) — but **no caller in the live app**,
  and **Swift `ControlClient` has no devices method at all.**
- **Headless posts a static blob only:** `harness/src/session.rs:147` & `p9-05-playback.rs:100` POST
  a hand-rolled `capabilities` object advertising codecs/profiles/`max_decode_height` — **no measured
  warm RTT, no downlink estimate.** That is decode-capability *advertisement*, not the SPT-07
  *measured envelope* probe.
- **The SPT-07 measured probe (warm min-of-N RTT + downlink + decode caps) is unbuilt everywhere.**
- **Ticket P9-07** (`docs/phase9/P9-07-capability-metrics-health.md`) already specs the full
  `native-client.md` report (real `jitter_buffer_ms`, `render_path`, live `session_metrics`
  `source:native`, AS10-11 health classification) — **appears unimplemented in core/Swift.** P3 should
  be built as P9-07's capability-report slice so all shells inherit it.

## (e) Diagnostics

`LatencyHUD.swift` + `FfiLatencyReport` surface cadence p50/p95, jitter σ, sustained fps, dims, and
g2g (only when a luma timecode overlay is present — honestly "unavailable" otherwise; see
`latency.rs`). **Not surfaced:** `abr_mode`, `transport.gcc_estimate_kbps`, `agent_adaptation`, the
health class, or live metrics. No source for those is wired yet (they'd come from the diagnostic
bundle / stats path, which doesn't exist on the native side).

---

## Prioritized plan

| # | Ticket | Effort | Contract change? | Notes |
|---|--------|--------|------------------|-------|
| **P1** | Live app requests High | S | **No** (`StreamSpec.h264_profile` exists) | Coupled to P3 if server gates High on device-caps eligibility |
| **P3** | SPT-07 measured capability probe at login | M | **No** (`DeviceReport`/`/v1/me/devices` exist) | Build in core (per P9-07), expose via FFI, call from Swift login |
| **P2** | Latency floor (reframed) | M | No | Measure native floor (needs g2g overlay); present fast-path = fragment shader; `rtpjitterbuffer` N/A |
| **P4** | Diag parity (`abr_mode`/gcc/adaptation) | M | TBD | Needs a data source first; lowest priority |

### P1 — make the live Swift app negotiate High (decode path already proven)
1. Add a quality/profile control that sends `stream.h264_profile` in `ControlClient.launch` (extend
   the launch body; the Rust munge already handles the resulting High/Main offer).
2. **Likely prerequisite: P3** — post device caps so the server deems the native client high-eligible.
   Confirm the server's gating rule before assuming order.
3. Verify: real decode of High from **both** aux-infra (VA `vah264enc`) and lab-host (`nvh264enc`), 0 decode
   failures, decoded frames > 0, and a quality-at-equal-bitrate (or bitrate-at-equal-quality) win vs
   constrained-baseline. The harness already exercises this headless; add the live-app check.

### P3 — port the SPT-07 capability probe (the real measured envelope)
Shapes + server consumer rules confirmed from the indexed monorepo (`web/src/webrtc/capability.ts`,
`control-plane/internal/session/{launcher,probe_envelope,store}.go`):
- **Native report = `NativeCapabilities`** (AS10-12) — additive superset of the web
  `DeviceCapabilities`, same `POST /v1/me/devices` + `user_devices.capabilities` JSONB. The fields the
  envelope actually consumes (`store.LatestProbe`): **`bandwidth_kbps`**, **`rtt_ms`**,
  `max_decode_height`, and a server-stamped `measured_at`. **The flat `codecs` map is the eligibility
  gate**; the rich `decode` matrix is forward-data only.
- **Measurement (mirror capability.ts):** RTT = 1 untimed warmup HEAD `/health` then **min-of-3** timed
  HEADs over the warm keep-alive (the #146 fix — a cold fetch measured 107 ms on a 5 ms LAN). Downlink
  = time a real ≥50 KB asset and use only body-transfer time, not TTFB.
- **#146/#147 "unmeasured → don't synthesize":** post `null` for an unmeasured number — never a fake
  low one. The server already guards: `LatestProbe` discards `bandwidth_kbps < 100` as a probe
  artifact and treats a missing/old `measured_at` as no-probe (default tier).
- **Build in `core`** (per P9-07, so all shells inherit), expose via UniFFI, call from Swift at login;
  replace the headless static blob with the same builder. **Verify:** a low-downlink native probe
  yields a `safe_ceiling` clamp below the tier ceiling on a *non-override* launch; a LAN probe is
  unaffected. NB: this envelope only fires on a **non-override** launch — see the P1 Path-A/B tension.

### P2 — latency floor (reframed away from the brief's gstreamer assumption)
- The `rtpjitterbuffer` lever does not exist. Real work: (1) get a **real g2g number** (the bench
  stream needs a luma timecode overlay; `latency.rs::record_overlay_g2g` is ready for it), re-measure
  the native floor; (2) trial the **fragment-shader present fast path** vs the current CPU-convert and
  measure g2g p50/p95. Acceptance: **no regression vs the #191 windowed-native win**.

### Escalate (contract changes — do NOT inline)
- **AV1** decode negotiation and any **new decode-capability signaling field** = `quasar-protocol`
  change → Opus + human sign-off, then bump `protocol.pin`. P1/P3 as scoped need **none** of this.
- **Track B `sendmmsg` pacer (#193):** N/A — libwebrtc already paces RTP on this path; do not add it.

## Verification discipline (unchanged)
`cargo fmt --all -- --check` · `cargo clippy --workspace --all-targets -- -D warnings` ·
`cargo test --workspace`. Live-test on **both** rigs (aux-infra AMD VA, lab-host NVENC) on **real** H.264
decode; measure g2g p50/p95 + confirm decoded frames > 0; never regress #191.
