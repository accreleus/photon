# P9-03 — libwebrtc-binding feasibility spike — GATE-RESULT

**Verdict: GO on the transport decision** (LiveKit prebuilt `libwebrtc` is the native
client's WebRTC engine), **with one server-side caveat that needs an operator decision
before P9-05/P9-09 can satisfy their "decode `high`" acceptance** (see Axis 2).

- **Date:** 2026-06-20
- **Host:** macOS (Darwin 25.6.0), `aarch64-apple-darwin`, Rust 1.96.0
- **Spike binary:** `spike/native-client/` (throwaway; not a workspace member)
- **Live rigs:** aux-infra (AMD VA, `vah264enc`, `http://192.0.2.8:8080`) and lab-host
  (RTX 5090 NVENC, `http://192.0.2.4:18080`)

The spike is a real native `signaling.md` answerer: it logs in to the live control plane,
posts a native capability report (`POST /v1/me/devices`), launches a session, connects to
`ws://…/v1/signal?token=…`, answers the host's offer, completes ICE→DTLS-SRTP, attaches a
`NativeVideoStream` to the incoming track, and counts **decoded** frames. It tears the
session down on exit.

---

## Version table

| Component | Version | Notes |
|---|---|---|
| `libwebrtc` (crate) | 0.3.37 | LiveKit safe bindings |
| `webrtc-sys` | 0.3.35 | cxx bridge to native |
| `webrtc-sys-build` | 0.3.18 | downloads the prebuilt binary |
| **libwebrtc (native)** | **m137** | per `webrtc-sys-build` CHANGELOG |
| Rust | 1.96.0 | |
| Target | aarch64-apple-darwin | x86_64-apple-darwin also configured |

**Required build flag (macOS):** `rustflags = ["-C", "link-args=-ObjC"]`
(`spike/native-client/.cargo/config.toml`). Without `-ObjC` the static ObjC categories are
dropped and the process aborts at `PeerConnectionFactory` create with
`+[RTCVideoEncoderVP9 scalabilityModes]: unrecognized selector`. This is the canonical
LiveKit macOS requirement (their `.cargo/config.toml`).

---

## Axis 1 — Platform matrix → **GO**

The prebuilt LiveKit `libwebrtc` (m137) **downloads, links, and runs on macOS arm64** —
empirically proven: `cargo build` succeeds and the binary constructs a live
`PeerConnectionFactory`, negotiates, and decodes (below). LiveKit `rust-sdks` ships prebuilt
binaries for macOS (arm64+x64), iOS, Android, Windows, and Linux, with VideoToolbox HW
decode on Apple — the credible cross-platform matrix P9-06+ inherit.

## Axis 2 — H.264 `main`/`high` decode → **transport+decode GO; `high` emission BLOCKED server-side**

**What works (proven, both rigs):** the native client completes the full WebRTC bring-up
and decodes a **live** stream from the real node-agent `webrtcbin` sender, headless. Numbers
below are from the **`profile_id=1080p60` launch on each rig** (the high-targeting run):

| | aux-infra (AMD VA) | lab-host (NVENC) |
|---|---|---|
| Launch | `profile_id=1080p60`, `RUN_SECS=12` | `profile_id=1080p60`, `RUN_SECS=10` |
| ICE→DTLS-SRTP | Connected | Connected |
| First decoded frame | **325 ms** | **216 ms** |
| Frames decoded | **1 501** | **1 790** |
| Throughput (frames ÷ window) | ~88 fps | ~119 fps |
| Frame dims | 1920×1080 | 1920×1080 |
| Audio track | present (Opus) | present (Opus) |
| Session teardown | DELETE 202 | DELETE 200 |

(Source: `/tmp/spike-aux-infra-high.log`, `/tmp/spike-lab-host-high.log` — the verdict JSON each
run prints on stdout.) "Throughput" is decoded-frames ÷ the measurement window
(`RUN_SECS` + settle); it is a *sustained-decode liveness* figure, **not** a per-frame
decode-time measurement (per-frame decode timing is a P9-05 latency-instrument job). A first
exploratory `profile_id=None` run on aux-infra (first frame 262 ms) independently showed the
same live-decode behaviour.

**What is blocked:** the live server **only ever offers `profile-level-id=42c02a`
(constrained-baseline)** — a single H.264 payload type — on **both** encoders, **even when
launched with `profile_id=1080p60`** (which `GET /v1/me/profiles` advertises as
`h264_profile: "high"`) **and after posting a native capability report** declaring
`decode.h264.profiles: ["constrained-baseline","main","high"]` (accepted, `200 OK`).

```
offer  H.264: 42c02a (constrained-baseline)   # webrtcbin is the offerer; it offered baseline only
answer H.264: 42e01f (constrained-baseline)   # our answer matched what was offered
server_h264_profile: "constrained-baseline"   # both aux-infra and lab-host, profile_id=1080p60
```

Node-agent logs (aux-infra) confirm the encoder is brought up **without** a high-profile cap:
`VA hardware encoder: vah264enc (… b-frames=0, ref-frames=1 …)` — no `profile=high`.

**Why this is not a libwebrtc NO-GO:** libwebrtc + VideoToolbox decodes H.264 `high`
(documented LiveKit capability); the binding, transport, jitter buffer, and decode path are
all validated above. The gap is purely that **the deployed node-agent encoder pipeline does
not emit `main`/`high`** to any client yet — consistent with the deployed control-plane also
**predating P9-01** (it rejects the `client_version`/`contract_version` login fields with
`400 malformed JSON body`). Emitting `high` requires server-side work in the **monorepo**
(node-agent encoder caps + the per-session profile-negotiation consumer that reads the
native capability report) — out of `quasar-client`'s scope.

**Therefore the literal GO acceptance — "decode one live H.264 `high` stream" — cannot be
met from this repo today.** It is gated on a cross-repo server change, not on the transport.

## Axis 3 — `VideoDecoderFactory` injection → **not exposed by the binding; fallback documented**

Source inspection of `libwebrtc` 0.3.37 finds **no `VideoDecoderFactory` injection point** in
the public Rust API (`grep -rni decoder_factory` → no matches; `PeerConnectionFactory::default()`
takes no args; `create_peer_connection(RtcConfiguration)` exposes only ICE config). libwebrtc
owns decode via its built-in VideoToolbox factory.

Per the ticket this is **not a NO-GO** — it reshapes P9-05's decode seam. The FFmpeg-later
seam (HEVC/AV1/Linux) must therefore use the **fallback**: pull frames at the binding's
exposed boundary (`NativeVideoStream` yields decoded `BoxVideoFrame`s today; an encoded-frame
tap needs either upstream binding work or the `packet_trailer` hook) and decode outside
libwebrtc. **Extra glue cost:** a custom receive/decode path rather than a one-line factory
swap — a P9-05 design input, transport unchanged.

---

## Recommendation

1. **Adopt LiveKit prebuilt `libwebrtc` (m137) as the native transport** — GO. Axes 1 and 3
   are settled; the transport/decode path is proven live on both encoders.
2. **Escalate the `high`-emission gap (operator decision):** P9-05/P9-09 acceptance ("decode
   `high`") depends on the **monorepo** node-agent emitting `main`/`high`. Options:
   (a) enable a high-profile encoder path + the profile-negotiation consumer server-side, then
   re-run this spike to capture the `high` NAL evidence; or (b) proceed building P9-05's decode
   path now and certify `high` once the server emits it. Either way, **do not fabricate a
   `high` result** — it must be measured against a real high stream.

## Reproduce

```
cd spike/native-client
STACK=aux-infra PROFILE_ID=1080p60 RUN_SECS=15 DUMP_SDP=1 cargo run
STACK=lab-host  PROFILE_ID=1080p60 RUN_SECS=15 DUMP_SDP=1 cargo run
```
