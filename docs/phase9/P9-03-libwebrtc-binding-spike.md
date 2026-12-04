# P9-03 — libwebrtc-binding feasibility spike (go/no-go)

> **SUPERSEDED** — predates the native client architecture reset (2026-09-02). See [../spec/native-client-architecture-reset.md](../spec/native-client-architecture-reset.md) for the current architecture and plan.

- **Tier:** **Opus** — this is the one ticket that can still invalidate the transport
  decision (Q7). It is the **first code written**. Treat its verdict as a gate.
- **Depends on:** P9-02 (workspace).
- **Touches:** `quasar-client` only; throwaway spike crate.

## Read first
- `docs/phase9/P9-00-overview.md` — why libwebrtc, why prebuilt, the FFmpeg-later seam.
- `spike/native-client/RESULTS.md` + memory `native-client-spike-186` — the tuned-
  webrtcbin numbers this must meet-or-beat, and the str0m NO-GO (don't relitigate it).
- LiveKit `rust-sdks` (`libwebrtc` / `webrtc-sys` crates) — current platform matrix,
  libwebrtc version, API surface.

## Scope — answer three go/no-go questions with evidence
1. **Platform matrix**: does the prebuilt crate ship binaries for macOS (arm64+x64) now,
   and credibly for iOS/Android/Windows/Linux? Record versions.
2. **H.264 `main`/`high` decode**: connect as an answerer to the **live** node-agent
   `webrtcbin` sender (aux-infra VA and lab-host NVENC, via the control-plane relay) and decode
   a stream — confirm it decodes **`main`/`high`**, not just constrained-baseline (the
   whole point vs. the browser). Capture first-IDR + sustained-frames evidence.
3. **`VideoDecoderFactory` injection**: confirm the Rust binding **exposes custom decoder-
   factory injection** (the FFmpeg-later seam). If it does NOT, document the fallback
   (pull encoded frames via libwebrtc's frame callback + decode outside) and the extra
   glue cost — this changes P9-05's decode-seam shape, not the transport choice.

## Acceptance
- A `GATE-RESULT.md` with a **GO / NO-GO** verdict and the evidence for each of the three
  questions (numbers, NAL dumps, version table).
- If GO: a minimal binary that completes ICE→DTLS-SRTP and decodes one live H.264 `high`
  stream from the real server, headless.
- If NO-GO on any axis: a written alternative (e.g. build-from-source cost, or
  webrtc-rs/str0m+custom-jitter) escalated to Opus + human before P9-05 starts.
