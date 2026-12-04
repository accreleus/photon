# Native client — feature-completeness assessment (2026-07-04)

Seed material for the full client specification. Produced during the quasar stabilisation session (see `quasar` repo `docs/reports/audit/client-completeness-2026-07-04.md` for the identical source assessment). Verdict: **not feature-complete — a working macOS vertical slice at the transport/protocol layer**, ~9/19 wire-contract surfaces fully implemented, ~6 partial, ~4 missing.

## Solid (de-risked, keep)

- **Shared Rust core**: control API client (auth/apps/sessions/devices, injectable transport, mock-tested); pure signaling FSM (answerer, one-offer-per-session); input wire (`mm/ma/mb/ms/k/ping/pong`, sub-pixel relative motion); full session-lifecycle FSM (queued/no-host/quota/host-lost/failover/reconnecting, documented transition table); capability-report builder (`native-client.md` `report_version:1`); UniFFI bindings.
- **macOS media path**: libwebrtc (m137) + VideoToolbox + Metal — spike-proven, windowed g2g p50 45ms vs browser 61ms.
- **SwiftUI shell basics**: login/Keychain, library+search, app detail, play embed, settings, latency HUD.
- **Harness**: headless login→launch→play→JSON report with p95 regression gate.
- **Distribution**: notarized `.dmg` release workflow (tag-driven), P9-10 closed.
- **Server side**: `client_type:"native"` Path-B launch lift MERGED in the monorepo (High-profile eligible).

## Load-bearing gaps (each has an open ticket)

| gap | ticket | detail |
|---|---|---|
| Observability parity | quasar#241 (P9-07) | capability-report producer, live `source:native` metrics, health self-classification, migration 0014 — none built |
| Version/capability handshake | quasar#236 (P9-08) | scaffolded (`CONTRACT_VERSION="p9-01"`), off-by-default, unenforced; no soft-warn/hard-gate UX |
| Shell completion | quasar-client#4 (P9-06) | no screens for queued / no-host / quota / host-lost / reconnecting; the shell is the only path that turns scaffolded audio into verified playback |
| **Audio** | (within #4) | `media_macos/audio.rs` is compile-only — runtime playback never verified |
| **`pc` separate-A/V PeerConnection** | none yet — **contract drift** | host now ships separate audio/video webrtcbins (quasar#304, signaling `pc` field); client FSM models single-PC only and ignores `pc` entirely |
| Gamepad | reserved (`gp` tag), by design | needs an `input.md` amendment (frozen contract — Opus + sign-off process) |
| Core review mediums | quasar-client#9 | dead `base_url`, `(503,None)→NoHost` masking, FSM table/code drift |

## Broader spec gaps (not covered by any ticket)

UX surface (multi-host/server switching, resume entry points, error/empty/loading states per screen); display modes (fullscreen semantics, HDR, VRR/ProMotion, multi-display) — capability report *declares* hdr/vrr but nothing consumes them; clipboard (no contract surface exists); update channel (Sparkle deferred, App Store variant undefined); network reach (TURN/WAN is Phase 8 — client is LAN/VPN-only today); platform matrix (Windows/Linux/iOS/Android thin-shell obligations undefined).

## Recommended spec shape (7 sections)

1. **Platform matrix** — macOS shipping; iOS/tvOS/Android/Windows/Linux as shared-core-contract targets with enumerated thin-shell obligations.
2. **Contract-conformance checklist** — every `control-api.md` / `signaling.md` (incl. `pc`) / `input.md` / `native-client.md` surface → required client behavior; one auditable table replacing scattered ticket scopes.
3. **UX specification** — session-FSM-state → screen matrix; library/settings/multi-host/resume; error + reconnect UX; compatibility (handshake) screens.
4. **Media pillars** — audio incl. separate-PC; fullscreen/HDR/VRR/multi-display; adaptive-playout ownership boundary vs libwebrtc (NetEQ).
5. **Input roadmap** — kb/mouse (done), gamepad + `input.md` amendment (frozen-contract process), clipboard (new contract surface proposal).
6. **Observability & telemetry parity** — P9-07 as first increment.
7. **Distribution & update channel** — dmg → Sparkle → App Store; versioning tied to the handshake.
