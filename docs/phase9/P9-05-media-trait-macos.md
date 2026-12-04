# P9-05 — Media trait + macOS implementation (the "it plays" slice)

> **SUPERSEDED** — predates the native client architecture reset (2026-09-02). See [../spec/native-client-architecture-reset.md](../spec/native-client-architecture-reset.md) for the current architecture and plan.

- **Tier:** **Opus** — the latency path. This is the integration the whole phase de-risks
  around.
- **Depends on:** P9-03 (GO verdict + binding), P9-04 (core skeleton + media trait).
- **Touches:** `quasar-client/core` (media trait impls). Server unchanged.

## Read first
- `docs/phase9/P9-00-overview.md` — the three-seam media trait; libwebrtc-owns-decode;
  FFmpeg-later.
- `P9-03/GATE-RESULT.md` — the binding's decoder-factory verdict (decides the decode seam).
- `spike/native-client/RESULTS.md` + memory `native-client-spike-186` — the present-path
  p95 tail finding (glimagesink/OpenGL through WindowServer) and why **Metal present** is
  the fix; the tuned-webrtcbin numbers to meet-or-beat.

## Scope — implement the macOS media stack behind the trait
- **transport**: libwebrtc PeerConnection as the `signaling.md` answerer, wired to the
  core's answerer state driver. Jitter buffer + congestion control are libwebrtc's
  (confirm it consumes the server's TWCC). One offer per session (no renegotiation).
- **decode**: H.264 via libwebrtc's built-in **VideoToolbox** decoder factory; confirm
  `main`/`high` decode. Keep the **`VideoDecoderFactory` injection point** exposed (the
  FFmpeg-later seam) per P9-03.
- **present**: **Metal** — render decoded frames to a Metal surface (the spike's p95 tail
  was the OpenGL present path; Metal is the documented fix). Direct GPU surface, no webview.
- **audio**: play the Opus audio track.
- Wire the **latency instrument** (port `latency.rs`) to measure g2g p50/p95 + present σ
  on this path.

## Acceptance
- Headless: connects to the **live** server (aux-infra VA + lab-host NVENC), decodes H.264
  `high`, sustains target fps, reports latency JSON.
- Windowed (Metal): a visible, playing stream; **g2g p50 ≤ browser** and **present σ**
  recorded; **p95 tail measured** (the named regression-gate threshold, set here).
- One `offer created` per session across the run; decode-factory injection point present.
