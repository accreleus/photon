# Photon: PyroWave over WebTransport (OF2-P)

Status: plan of record, Stage 0. Owner decision 2026-11-26: start now, in parallel with phase 1.
This supersedes the phase 1 obligations in `photon-0.6-client-spec.md` §4.9 (never claim
`webtransport`/`webcodecs`/`webgpu`, never send `transport`/`pyrowave`, hide the Ultra-low latency
row), and moves ACC-41 / P06-015 and ACC-35 / P06-009 into this plan. It changes them only once
Stage 3 lands.

Goal: Photon on macOS can pick **Ultra-low latency (PyroWave)** wherever the server offers it,
stream it over WebTransport, and decode and present it on the GPU. Input, audio and stats match
the WebRTC path wherever WebTransport carries them. WebRTC stays the floor.

**Contract.** `protocol/` at `730d128`: `transport-webtransport.md` (`wt_proto` 1, amendments 54,
63, 65, 67, 73, 74, 93, 95, 96), `codec-pyrowave.md` (amendments 55, 58, 72) and `control-api.md`
§Transport, §Ultra-low latency (PyroWave) and §The device probe. Every field this plan uses is
already in `openapi.yaml` and `core/src/api/generated.rs`: the launch request's `transport` and
`pyrowave`, `transport_options`, `Session.pyrowave`, and `LaunchProfile.pyrowave`. **No contract
change is needed.** If a stage finds that one is, it stops and reports.

**References, read only.** The web client (`quasar/web/src/webtransport/`, `web/src/pyrowave/`)
is the behaviour and algorithm reference. It is never vendored. The upstream shaders are
`Themaister/pyrowave@7fe0e266` (MIT): `wavelet_dequant.comp`, `idwt.comp`. Photon's decoder is
its own MSL port of them, written from the bitstream spec at that pin, with attribution in the
file header.

## 1. Architecture

```
control plane ──launch 201: transport_options.webtransport {url, token, cert_hashes}
                                    │
core::webtransport (tokio, wtransport/quinn)
  session: connect + pin ─ control stream (hello/hello_ack/ping/feedback/input/nack/bye)
  datagram demux ─┬─ 0x01 video ─┬─ pyrowave::Receiver ─> FrameUpload ─> pyrowave::MetalDecoder ─┐
                  │              └─ AU reassembly + NACK + FEC ─> appsrc ! parse ! vtdec ───────┤
                  ├─ 0x02/0x06 audio ─> dedupe ─> appsrc ! opusdec ─> existing audio sink      │
                  └─ 0x04 FEC                                                                    │
  input ─> control stream (press/release) | 0x03 datagram (motion)         CVPixelBuffer (NV12)  │
                                                                                                 v
                                  existing PresentSchedule (#330/#378) ─> MetalSink ─> CAMetalLayer
```

- **New modules in `core`.** `pyrowave/` holds the bitstream parsing, the block layout, the
  datagram receiver and concealment. It is platform-neutral, pure, and always compiled.
  `pyrowave/metal.rs` is the decoder, for macOS under `gstreamer-macos`. `webtransport/` holds
  the session, framing, reassembly, feedback, FEC and input routing, under a new `webtransport`
  feature that the shell's macOS build turns on.
- **One media session, two transports.** `media_gstreamer` keeps WebRTC. A WebTransport session
  is a second candidate behind the same `MediaCandidate` events (`FirstFrame`, stats, input
  ready). The shell, loader, HUD and stream health see the same signals. Only the transport and
  decode stages differ.
- **Standard codec over WebTransport is in scope.** Once the probe claims WebTransport, any
  session on a `webtransport` profile, the instance default included, is planned onto it,
  PyroWave or not. The agent can also step a PyroWave session down to its standard codec over
  the same connection (`congestion`, `rtt_too_high` and so on). Photon decodes H.264 and HEVC
  access units from WebTransport through `appsrc ! h264parse|h265parse ! vtdec`, the same
  VideoToolbox path and appsink as WebRTC. It keeps both decoders ready while the session is
  PyroWave-eligible (`codec-pyrowave.md` §Switching codec).

## 2. WebTransport client crate

**`wtransport` 0.7.2** (MIT OR Apache-2.0). Built with `default-features = false` and
`features = ["ring"]`, plus `self-signed` in fake-quasar only.

- It is pure Rust on `quinn` 0.11 and `rustls` 0.23, the rustls line core already uses, with the
  `ring` provider core already selects. It adds no C or system dependency.
- It supports datagrams (`send_datagram`, `receive_datagram`, `max_datagram_size`), bidirectional
  streams, and a custom `rustls::ClientConfig`. It also has a server side, which fake-quasar
  uses (§8).
- `x509-parser` 0.17 comes in beside core's 0.18. That is acceptable. A version bump that
  unifies them is a follow-up.
- Rejected: `web-transport-quinn` 0.14. Its recent releases pull in unfamiliar crates (`kio`,
  `rind`, `rind-rustls`, `jni`) that would need a supply-chain review. The others are
  browser-only crates or are not quinn-based.

Every new crate is pinned in `Cargo.lock`, and licences are checked with `cargo license`. The
repo has no `deny.toml`, so `cargo audit` (`.cargo/audit.toml`) runs as well. Nothing that is
not MIT, Apache-2.0, BSD or ISC is accepted. Stage 2 stops on any exception.

## 3. Trust (TLS)

The WebTransport URL is the agent's or an edge's, not the control plane's (`control-api.md`
§WebTransport endpoint). The trust policy extends `tls_pin.rs` rather than forking it: one
`ServerCertVerifier` with these paths, in order.

1. **`cert_hashes` non-empty (direct mode).** Accept a leaf whose DER SHA-256 equals one of the
   hashes (at most two during rotation), as the browser's `serverCertificateHashes` does. The
   wall clock must be inside the leaf's validity. The validity must be ≤ 14 days, and the key
   must be ECDSA P-256. Hostname and chain are not checked, as on the existing leaf-pin path.
   Nothing else is accepted, and public roots are not consulted.
2. **`cert_hashes` empty (edge mode).** Public roots via `webpki-roots`, as on path 1 of
   `tls_pin`. If that fails, the **player's stored pin** for this server (`ServerPin::Leaf` or
   `ServerPin::Ca`) applies, exactly as for the signaling socket. This covers a self-hosted edge
   that reuses the control plane's pinned certificate. A server with no pin gets public roots
   only.

ALPN is `h3`. Tests cover each path, a wrong hash, an expired leaf, a leaf over 14 days and a
non-P-256 key.

## 4. Session establishment and framing

Following `transport-webtransport.md` and the web client's `webTransportMedia.ts` timings:

- Open the session to the opaque `url`, then open one bidirectional control stream. Framing is a
  u32 little-endian length, then JSON, with a 64 KiB cap. Above the cap, close with `4400`.
- Send `hello {wt_proto: 1, token, session_id, client: "native", fec: ["xor"], audio_red: true,
  pyrowave: <decoder ready>}`. `pyrowave: true` is sent only once the Metal decoder's pipelines
  are built on this device.
- Before `hello_ack`, send nothing else and drop every datagram.
- Handle `hello` errors as in the contract table:
  - `session_not_ready`: retry the same token after 250 ms.
  - `auth_failed`: mint a fresh token once (`POST /v1/sessions/{id}/transport-token`), then fall
    back.
  - `session_ended` and `taken_over`: stop, with no fallback.
  - Anything else: fall back.
- Deadlines: 10 s for the handshake to `hello_ack`, and 60 s overall for connect.
- `config_id`: a frame whose `config_id` has no `hello_ack` yet is held for up to 1 s. Frames of
  an older `config_id` are dropped. A re-sent `hello_ack` with a new `video.codec` switches the
  decoder by `config_id`, never on receipt. `codec_switch_reason` goes to the HUD and to the
  Codec note.
- Ping once a second on the control stream, never on the input channel. Answer agent pings at
  once. The ping/pong `tw` drives `clock_offset.rs`, which maps `capture_us` for glass-to-glass.
- Send `feedback` every 50 ms while datagrams arrive (`arrivals_b64`, reorder hold per amendment
  73, `decoded` per amendment 96). PyroWave sends no `decoded`.
- Teardown is `bye {reason: "client_closed"}`, then close `0`. Close `4410` or
  `bye taken_over` shows "taken over elsewhere", with no reconnect and no fallback.
- Reconnect after a lost connection: mint a fresh token, then connect again. At most one re-mint
  per 10 s (`REMINT_MIN_INTERVAL_MS`).

Datagram parsing (the 25-byte video header, the 12-byte PyroWave header, audio, FEC) is pure Rust
over `&[u8]`, with serial-number arithmetic for every sequence number. It gets table tests and
fuzz-style malformed-input tests.

## 5. Jitter, reorder and playout

- **PyroWave** (`codec-pyrowave.md` §Receiving, web `receiver.ts`):
  - Each datagram is validated by the contract's drop rules, and its coverage range is marked
    on arrival. Block offsets and payload are written into the frame's upload buffer as the
    datagram arrives (B00's SHOULD), not after the frame completes. Oversized blocks are
    rejoined from their `kind = 1` parts.
  - A frame is decoded when all `frag_count` datagrams have arrived, or at a deadline of one
    frame interval after its first datagram, with what arrived. After a process stall the
    deadline extends to at most four frames, then the late tail is concealed (`pyrowaveStall`,
    #1635). A complete newer frame never waits behind an older incomplete one, and a frame that
    is not after the last decoded `frame_seq` is dropped.
  - At most four incomplete frames are held.
  - PyroWave sends no NACK, no keyframe request and no extra playout cushion.
- **Standard codec over WebTransport:** reassembly by `frame_seq`/`frag_index`, XOR FEC first,
  then NACK with an RTT-timed repeat. The late rule, `keyframe_request` (`late` carrying
  `decoded`) and recovery frames follow §Loss recovery. A decoded frame goes straight to the
  present schedule. The web client's playout cushion (`playout.ts`) is deferred until a lab
  capture shows judder that PresentSchedule's depth-2 pacing does not absorb.
- **Present:** both codecs feed the existing `PresentSchedule` (paced to the display link,
  depth 2, trim at 1.75 intervals) and `MetalSink`. No second pacer.

## 6. Decoder

**Choice: a Metal compute port (MSL) on `objc2-metal`.** wgpu with Photon's own WGSL was the
alternative.

| | Metal (chosen) | wgpu, Metal backend |
|---|---|---|
| Dependencies | none new: `objc2-metal` and runtime MSL compile, as in `metal_render.rs` | wgpu, naga, wgpu-hal: large, plus a second Metal device |
| Output to the presenter | writes into an IOSurface `CVPixelBuffer` through `CVMetalTextureCache`: the existing zero-copy path, no presenter change | needs a wgpu-hal texture import of an IOSurface, which is unsafe and version-fragile, or an extra copy |
| Subgroups / fp16 | simdgroup width 32, which divides 128 for the dequant scan; `half` is native | WGSL `subgroups` support on Metal varies by wgpu version |
| Reuse on Linux later | none: a Vulkan or wgpu backend would be new | some |

Metal costs less and risks less on the platform this plan ships. The platform-neutral receiver
and layout sit behind a small `PyroWaveGpu` trait, so a later Linux backend changes nothing
upstream of it.

The **pipeline** follows upstream: 4:2:0, 5 DWT levels, CDF 9/7 lifting. Stage 1 keeps fp32 for
both maths and storage (upstream's precision 2): the bench leaves ample headroom, so fp16 storage
is not worth its precision cost yet.

1. CPU (receiver): a block table of `N` u32 entries (payload offset, `ZERO` or `LOST`), plus the
   packed payload, in a `shared` `MTLBuffer` from a small ring. No per-frame allocation.
2. `dequant` kernel: one 128-lane threadgroup per 32×32 block. It decodes bitplanes into fp16
   coefficients in a persistent per-configuration coefficient buffer. A `ZERO` block writes
   zeros. A `LOST` block writes nothing, so the previous frame's coefficients stay: that is
   §Loss concealment for free.
3. `idwt` kernels: one dispatch per level, all three components in z (web B00: 13 dispatches
   down to 5).
4. The last level writes 8-bit Y into plane 0 (`R8Unorm`) and interleaved CbCr into plane 1
   (`RG8Unorm`) of an NV12 `CVPixelBuffer` from a `CVPixelBufferPool`. The colorimetry is
   BT.709 with the range from the header, so `MetalSink`'s native path draws it as it does
   VideoToolbox frames, with `cpu_copies = 0`.
5. The command buffer's completion handler pushes the frame to `PresentSchedule`. At most two
   decodes are in flight (web #1416).

It shares the presenter's `MTLDevice` and uses its own command queue. Any failure (a pipeline
build, a command-buffer error, a header over the negotiated size) sends `codec_fallback
{reason: "decode_error"}` once per configuration. The agent then switches to the standard codec.

**Golden tests (Stage 1).** The quasar fixtures `testdata/pyrowave/` (MIT, synthetic, 1.1 MB)
are copied into `core/testdata/pyrowave/` with their manifest and a provenance note. For every
fixture:

- **vs the reference decode** (`.ref.yuv`): PSNR ≥ 45 dB and max abs error ≤ 1 on every plane.
  This is the manifest's `decoder_bar`, which the web's WGSL met at 63.9–65.5 dB.
- **vs the source** (`.src.yuv`): PSNR ≥ `psnr_ref_vs_src_db − 0.5 dB` per plane, with the
  recorded value capped at 60 dB.

Concealment tests: the same frame decoded with chosen blocks marked `LOST` reproduces the
previous frame's coefficients there, and `ZERO` decodes as zero.

**Benchmark (Stage 1).** GPU time per frame (the command buffer's `GPUEndTime −
GPUStartTime`), median and p99 over 300 frames, at 1920×1080 and 3840×2160 on this Mac.
- **Targets:** ≤ 2 ms at 1080p and ≤ 6 ms at 4K, about a third of a 60 fps frame.
- **Inputs:** no 1080p or 4K encoder runs here (the encoder is Vulkan), so the bench builds
  frames at the target layout from real fixture blocks (`detail_320x192_xhi`), re-indexed to
  fill every block index. The bitstream is valid and the per-block work is realistic; the
  picture is meaningless.
- **Real streams:** Stage 4's lab capture supplies them, and the bench is re-run on that
  capture.
- **Measured (Stage 1, Apple M5 Pro, release build, 300 frames):** every fixture meets both bars,
  with the worst plane at 62.85 dB against the reference decode and max error 1. The 1080p bench
  takes 0.32 ms median (0.76 ms p99) with every block from `xhi` (about 740 Mbit/s at 60 fps).
  The 4K bench takes 1.28 ms median (1.42 ms p99). Both are well inside the targets. Rerun the
  bench with
  `cargo test --release -p quasar-client-core --features gstreamer-macos --lib pyrowave_bench --
  --ignored --nocapture`. It writes `build/pyrowave-bench.txt`.

## 7. Audio and input

- **Audio:** channel `0x02`, plus `0x06` redundancy (`audio_red: true`).
  - Copies are deduplicated by `packet_seq`, and a packet missing past its deadline goes to
    Opus PLC.
  - Packets go to `appsrc ! opusdec` into the existing audio sink. The present path's
    delay-budget policy (`delay_budget.rs`) sets the depths.
  - Audio is synced to video by `capture_us`, mapped through the clock offset.
  - Audio failures never end the session, as on the web.
- **Input:** `input.md` events from the existing `input.rs`/`keymap.rs`, verbatim.
  - Every press and release (`k`, `mb`, a `gp` whose buttons changed, touch start and end) goes
    on the control stream.
  - `mm`, `ma`, `ms` and axis-only `gp` go as `0x03` datagrams.
  - After 100 ms without a datagram (`inputSender.ts`), the last continuous state is re-sent on
    the control stream.
  - Input ready is reported at `hello_ack`.
- **Microphone (`0x05`):** only when `hello_ack.mic` is present. It reuses `microphone.rs` with
  `opusenc`, 10 ms mono. It is cuttable from Stage 3 if the session has no mic grant path yet.

## 8. Capability claims and launch

`capability.rs` adds the three amendment 54/55 probe objects. They are claimed **only when the
path is built and ready on this device**:

```json
"webtransport": { "available": true, "datagrams": true },
"webcodecs": { "h264": <hw>, "hevc": <hw>, "av1": false, "opus_decode": true, "opus_encode": <mic> },
"webgpu": { "available": true, "features": [] }
```

- `webtransport` is claimed when the `webtransport` feature is compiled in.
- `webcodecs.<codec>` mirrors `HardwareDecode` for the WebTransport `appsrc ! vtdec` path.
  `av1` stays false until that path exists.
- `webgpu.available` is claimed only when the Metal decoder's pipelines built on this device.
  The contract allows it for a native client that can present the frames (`control-api.md`
  amendment 78). `features` stays empty because the server reads nothing from it.
- `render_path` gains the value `"webtransport+pyrowave-metal"` when a session runs on it.
- The guard test in `capability.rs` (ACC-41) is replaced on purpose. It now asserts that the
  keys are absent when the decoder or the feature is absent, and present and true when they are
  available.

**Launch options.** The profile's `pyrowave` object (`mode`, `available`, `reason`, `auto`,
`auto_reason`) drives the fifth Codec row in place of the hard-coded "not in this app" row.
- The row is enabled when `available`, and disabled with the server's reason otherwise, in
  plain words for each code: `profile_disallows`, `host_no_pyrowave`, `device_no_webgpu`,
  `device_no_webtransport`, and an open string read as itself.
- Picking it sends `pyrowave: true`, with no `stream.codec`. `transport` is never sent (amendment
  58: developer switch only).
- Per the contract a rung never names `pyrowave`. A `pyrowave` rung from an older server keeps
  mapping to `Unknown` and leaves the standard codec list, but it **no longer hides the
  profile**. The PyroWave row comes from `profile.pyrowave` alone.
- The Codec note follows `Session.pyrowave` in the contract's order (`active` and `auto`,
  `active`, a switch off, `auto_reason`, `reason`).
- `negotiated_codec` is reported as `video/pyrowave` while PyroWave decodes.
- The launch flow reads `session.transport` and `transport_options`. A WebTransport session
  attaches the WebTransport candidate. Otherwise WebRTC attaches as today.
- An Auto launch on a `prefer` profile needs a probe from the last 10 minutes. Photon re-posts
  its probe before launch when its last post is older than that.

**HUD and stats.** The HUD gets the codec (`PyroWave`), transport (`WebTransport`), decode GPU
time, received/zero/lost blocks per frame, datagram loss, feedback rate and RTT from ping, next
to the existing fps, present and glass-to-glass lines. The same values go into the stats
uploads.

## 9. Fallback to WebRTC

Following `control-api.md` §Transport fallback and the web client's `fallback.ts`, a session
falls back on:

- the connect or handshake deadline;
- `connect_failed`, `auth_failed` after one re-mint, `unsupported_version`,
  `takeover_rate_limited` or `internal`;
- a decoder that cannot configure (`decoder_unsupported`);
- repeated decode failure (`decode_error`);
- a stream lost that a fresh token does not restore (`stream_lost`).

A fallback closes WebTransport first: `bye client_closed`, close, and no further `hello`. It then
opens signaling with the launch's `signaling` token, or mints one with
`POST /v1/sessions/{id}/signaling-token` past its TTL. It posts the `transport.fallback` trace
event and keeps the session on WebRTC for the rest of its life in this app run. There is no
fallback after `session_ended` or a takeover. A PyroWave decode failure first sends
`codec_fallback` and stays on WebTransport with the standard codec. It falls back to WebRTC only
if the standard codec also fails.

## 10. Testing

- **Unit (pure, every platform):**
  - datagram and control framing, serial arithmetic
  - the PyroWave receiver: coverage, oversized parts, drop rules, deadline and stall
  - XOR FEC, NACK timing, feedback encoding
  - the trust verifier
  - capability claims, launch-option projection, the Codec note, fallback reasons
- **Decoder (macOS, Metal):** the golden fixtures and concealment tests (§6), and the bench as
  an ignored test or a `bench` binary that records its numbers in `build/`.
- **Transport (offline):** fake-quasar gains a minimal WebTransport endpoint (`wtransport`
  server, self-signed P-256 leaf, 13-day validity, its hash in `cert_hashes`).
  - It implements `hello`/`hello_ack`, ping/pong and feedback intake, and logs input.
  - It sends PyroWave frames built from the fixtures and packed per §Packing, including
    oversized parts, at a scripted fps.
  - It sends Opus packets with redundancy.
  - Scripted faults: drop or reorder datagrams, `session_not_ready`, `auth_failed`, a codec
    switch to H.264 with a new `config_id`, `bye taken_over`, and silence (for fallback).
  - The launch scenario returns `transport: webtransport`, `transport_options` and a profile
    with `pyrowave.available: true`.
- **e2e offline (Stage 4):** an e2e plan `pyrowave-offline.json`. Select the PyroWave Codec row,
  launch, see frames flow (`frames_at_least`), check the HUD shows `PyroWave` and
  `WebTransport`, and stop.
  - A fault variant checks the fallback reason on the HUD.
  - The run follows the shared-display rule (`pgrep -fl photon-e2e`) and the gates in
    `of2-common.md`.
- **Lab plan:** `pyrowave-check.json`, for the owner's production host on the LAN.
  - It launches with PyroWave picked, records a stream capture of the raw datagrams and
    `hello_ack` to `build/`, and asserts `Session.pyrowave.active`.
  - It records decode GPU time, present cadence and glass-to-glass at 1080p60 (and 4K if
    offered), then stops.
  - The capture then feeds the decoder bench and a replay test.

## 11. Stages

Each stage is committed and pushed on `feat/photon-pyrowave`, with a report after each.

| Stage | Deliverable | Done when |
|---|---|---|
| 0 | this spec | committed and pushed |
| 1 | `core::pyrowave` bitstream and layout, the Metal decoder, fixtures, the bench | golden bars pass on this Mac; bench numbers recorded |
| 2 | `core::webtransport`: trust, session, framing, PyroWave receiver, AU reassembly with NACK and FEC, feedback, audio, input; the scripted agent (`webtransport::agent`, feature `webtransport-agent`) that fake-quasar serves | `core/tests/webtransport.rs` streams fixtures through the agent over loopback QUIC and gets back exactly the uploads the files give; licences checked. fake-quasar's launch scenario starts the agent in Stage 4 |
| 3 | integration: capability claims, launch options and the launch request, WebTransport candidate attach, present and HUD stats, standard codec over WebTransport, fallback; capability test updated | root gates green; launch-options snapshots updated on purpose |
| 4 | e2e offline plan and the lab plan with capture | e2e green 2× with the shared-display rule; `pyrowave-check.json` ready for the owner |

### Stage 3 as built (2026-11-26)

- The switch is `capability::WEBTRANSPORT_CLAIMS`, now on. The probe claims the three keys only
  when the macOS build has the `webtransport` feature **and** the Metal decoder builds on this
  GPU. The report and `player::webtransport_playable()` both ask
  `capability::webtransport_ready()`, so a client claims WebTransport exactly when it accepts a
  WebTransport launch.
- The engine (`media_gstreamer::wt_media`) adds a watchdog for the standard codec. If no frame
  decodes 4 s after the first access unit, it falls back with `decoder_unsupported`, so a
  VideoToolbox failure never leaves the loader stalled.
- Deferred, and recorded here on purpose:
  - **`auth_failed` re-mint.** The engine falls back at once instead of minting a fresh
    transport token first. The contract allows this: it is a fallback.
  - **The microphone over `0x05`.** `webcodecs.opus_encode` stays false.
  - **The input-channel clock offset.** The `trace/clock` posts that feed glass-to-glass are not
    produced on this transport yet, because ping/pong rides the control stream.
  - **The playout cushion** (`playout.ts`).
- **No change for `pyrowave` rungs.** The contract says no rung ever names `pyrowave`, so a
  `pyrowave` rung still maps to `Unknown` (ACC-35). The PyroWave row comes from the profile's
  `pyrowave` entry alone.
- **The HUD.** Its Codec reads "PyroWave" while the engine reports `video/pyrowave`.
- **Offline runs.** The shell's `fake-engine` build attaches core's real engine for a
  WebTransport session. fake-quasar's `pyrowave` scenario starts a real loopback agent per
  launch.

### Review fixes (PR #383, 2026-11-26)

- **Threads.** The session runs on its own thread and runtime (`session::spawn_thread`). PyroWave
  frames reach the engine through a two-frame latest-frame slot (`session::FrameSlot`): the codec
  is intra-only, so a decoder that falls behind skips frames and never stalls the network task.
  Decodes are asynchronous: at most two command buffers in flight, each handing its pixel buffer
  to the presenter from Metal's completion handler.
- **Closing.** A close during the handshake ends it at once; a dropped command sender closes the
  session once. A session that ends without `Closed` falls back with `internal`.
- **PyroWave fallback deadline.** A configuration whose decoder fails to build or decode asks for
  `codec_fallback` once; if the agent keeps it for 3 s, the engine falls back to WebRTC with
  `decode_error`.
- **Bounds.** At most `frag_count` FEC repairs per frame, repeats ignored; 32 MiB of held
  standard-codec frames, oldest dropped as late past it; oversized-block part slots at most
  `frag_count` per PyroWave frame; a quantiser exponent above 24 loses the block.
- **Decoder.** The chroma pass crops to the CbCr plane (it wrote past it); a SIMD width of at
  least 16 is required; the coefficient buffer starts zeroed.
- **A repeated `config_id`** with a different `video` (new dimensions) rebuilds the receiver.
- **Release builds.** The app's release build fails if core's `webtransport-agent` is on.
- **After develop 3d01125.** The loader's audio hold (`HoldStreamAudio`) reaches the
  WebTransport engine, which silences its audio branch as the WebRTC one does. The HUD's series
  come from this transport too: frames decoded, the control stream's round trip, the receive rate
  and, for PyroWave, the receive hold (first datagram to decode) as the jitter buffer.

### Second review fixes (PR #383, 2026-11-27)

- **Control writes are bounded.** Each write on the control stream waits at most 1 s for the
  agent's stream credit (`bye` waits `BYE_FLUSH`). Past that the connection closes as lost
  (`stream_lost`). An agent that stops granting credit while still answering keep-alives can no
  longer hold the session loop. `WtMedia::stop()` joins the session for at most 2 s and then
  leaves it to end alone, so a fallback never hangs the candidate thread.
- **Overall connect deadline.** §4's 60 s bounds the whole connect, every `session_not_ready`
  retry included. Each attempt keeps its own 10 s.
- **Signaling token TTL (§9).** Up to 45 s after the WebTransport attach, a fallback uses the
  launch's signaling token. After that, the token's 60 s TTL has passed or is close. The engine
  then reports `transport.fallback` with `needs_signaling` and keeps the session. Policy mints a
  new token with `POST /v1/sessions/{id}/signaling-token` and sends `Reattach` with offers for
  both peers. If the mint fails, the session goes through the full-drop recovery ladder.
- **Bounded queues.** The H.264/HEVC and Opus appsrcs hold at most 16 MiB and 256 KiB, then drop
  their oldest buffers (`leaky-type=downstream`). They never block, so a decoder that keeps up
  sees no change in latency.
- **Smaller fixes.** A pong whose `tc` gives no valid `Duration` is dropped. FEC repairs are
  indexed by the fragments they cover, so a fragment checks only its own groups. A repeated
  `hello_ack` for the same `config_id` keeps the 3 s PyroWave decode-failure deadline running.
- **Certificate rotation.** The agent's certificate hashes are fixed when the launch response
  arrives, and only a launch's first attach uses WebTransport; re-attaches are WebRTC (§8). A
  certificate the agent rotates mid-session therefore fails the pin on any new connection, which
  falls back to WebRTC (`connect_failed`). The next launch carries the new hashes. The contract
  allows at most two hashes during rotation (§3), and both are pinned.

## 12. Risks

- **Standard codec over WebTransport widens the scope.** Claiming WebTransport sends every
  WebTransport-profile session down this path, PyroWave or not. Mitigation: H.264 and HEVC reuse
  the VideoToolbox path through `appsrc`, and fallback catches any gap. If Stage 3 slips, the
  claims stay off, so nothing regresses.
- **Decoder precision.** Apple GPUs may round differently from the reference. The bar allows max
  error 1, and if fp16 storage misses it the fallback is fp32 storage (upstream's other
  precision).
- **Bench inputs are synthetic** until the lab capture. They could understate the worst case
  for entropy decode. The lab bench is the number of record.
- **QUIC at 200+ Mbit/s in user space.** quinn's receive path and datagram queue may drop under
  bursts of about 380 datagrams per frame. Mitigations: a large receive buffer
  (`SO_RCVBUF`), a dedicated receive task, and measuring receive loss in the HUD. The agent's
  step-down (`congestion`) is the contract's own safety net.
- **The agent's RTT gate (`max_rtt_ms` 5)** keeps PyroWave LAN-only. An offline e2e cannot
  exercise it. The lab plan checks `switch_reason` when it is refused.
- **Auto pick needs a fresh probe with network figures** (10-minute window). Without one, an
  Auto launch reads `no_measurement`. An explicit pick is unaffected.
- **Crate churn:** `wtransport` is on 0.x. It is pinned in `Cargo.lock`, and an upgrade is its
  own change.
