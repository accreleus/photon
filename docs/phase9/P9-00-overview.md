# Phase 9 — Native client (cross-platform): breakdown & tickets

> **SUPERSEDED** — predates the native client architecture reset (2026-09-02). See [../spec/native-client-architecture-reset.md](../spec/native-client-architecture-reset.md) for the current architecture and plan.

**Goal:** a **first-party, cross-platform native client** that connects through the
control plane exactly like the browser, plays at **parity-or-better latency**, and is
built on **one shared Rust core** so each new platform is a thin shell, not a rewrite.
**macOS ships first**; Linux / iOS / Android / Windows are fast-follow on the same core.

> Read `CLAUDE.md` first (invariants + current-phase rules). This plan applies it.
> **This supersedes the Phase 9 scope stub.** The stub framed Phase 9 around a
> *custom UDP transport* and a *community client SDK* as the centerpiece. The phase-start
> grilling (2026-06-20) **refines that**: Phase 9 is **WebRTC-via-libwebrtc, client-only**,
> shipping first-party native clients; the **custom UDP transport is deferred** (its
> invariant-#3 slot stays reserved — see #193 packet-pacing, #227 LTR/intra-refresh).
> The stub's still-valid decisions (transport-is-an-interface; protocol docs enable
> third-party clients; resume/move-device as a natural later feature) are folded in below.

## What changed from the stub, and why

| Stub framing | Phase-9 decision | Why |
|---|---|---|
| Custom UDP transport is the centerpiece | **WebRTC via libwebrtc**, client-only; custom-UDP deferred | libwebrtc ships a production jitter buffer + congestion control that already speaks the server's TWCC. Keeps Phase 9 **client-only** (server unchanged) vs. an open-ended both-ends transport rewrite. The str0m spike (#189) lost on exactly the p95/jitter axis libwebrtc solves. |
| Primarily a community SDK | **First-party native clients**; protocol docs still enable third parties | There is no second consumer asking for an SDK yet; "design for the end state" is satisfied by a transport/decode-agnostic **internal** core, not a prematurely-frozen public API. |
| Native UDP beats the browser jitter floor | True, but **not this phase** | The macOS spike (#191) already beats the browser at p50 on tuned WebRTC; the residual is the **present path** (p95 tail), addressed by Metal present — not by changing transport. Jitter-floor reclamation via custom UDP is a later, data-driven (#193/#227) call. |

## Design stance (decided at phase start, 2026-06-20)

The phase-start grilling resolved the full architecture tree. The load-bearing calls:

1. **Cross-platform, macOS first.** Genuine native targets are three families — Apple
   (macOS/iOS/tvOS), Android (phone/tablet/Android TV), desktop (Windows/Linux). The
   **web SPA covers the rest**: Samsung **Tizen** and LG **webOS** TVs are *web*
   runtimes, so the existing `web/` app is their native delivery. The native client
   mirrors the **user** surface (`/app/*`) only — **admin stays web-only**.

2. **Fat shared Rust core, thin native shells.** The core owns everything platform-
   independent: the control-plane protocol client (auth + launch over `control-api.md`),
   the **`signaling.md` WebRTC answerer**, input encoding (`input.md`), the session state
   machine, the latency instrument, the capability report, the version/capability
   handshake, and **health self-classification**. UI shells are thin: **SwiftUI** (Apple
   family — one codebase ≈ macOS + iOS + tvOS), **Compose** (Android family), and a
   **Rust-native GUI** (egui/Slint) for the Windows/Linux desktop shell. The Rust→native
   boundary is **UniFFI**.

3. **One homogeneous media stack, built once.** The existing `spike/native-client/` was
   always throwaway; keeping it only defers the rewrite. Media sits behind a **trait with
   three seams — transport / decode / present** — built once and reused on every platform.

4. **Transport: WebRTC via libwebrtc; client-only; server unchanged.** libwebrtc is the
   only cross-platform native WebRTC with a production jitter buffer + congestion control.
   The node-agent `webrtcbin` sender, the signaling relay, ABR/TWCC/GCC, and per-session
   profile negotiation **all keep working untouched**. The **custom UDP transport is
   deferred** to a later phase (invariant #3 reserves the slot).

5. **libwebrtc sourced as prebuilt binaries** (LiveKit's `libwebrtc`/`webrtc-sys` Rust
   bindings) — **no depot_tools/GN**. Decode is **owned by libwebrtc** (VideoToolbox on
   Apple) for H.264, today's only codec. **FFmpeg is deferred** as an injectable
   `VideoDecoderFactory` for the HEVC/AV1/Linux decode-expansion lever — a clean, additive
   swap *above which nothing changes* (transport, jitter buffer, present, UI all untouched).

6. **macOS = Rust core (UniFFI) + SwiftUI + libwebrtc + VideoToolbox + Metal present.**
   The SwiftUI shell is ~80% reused for iOS/tvOS later.

7. **Separate `quasar-client` repo, fresh seed.** The toolchain (libwebrtc C++, Xcode,
   Gradle, MSVC) and release cadence (app-store review vs. continuous server deploy) have
   nothing in common with the server monorepo's Docker/Rust/Go model. The spike stays in
   the monorepo as read-only reference until the new client reaches parity.

   **Contract sharing — `protocol/` is extracted into its own `quasar-protocol` repo**
   (decided 2026-06-20). A git submodule cannot reference a *subdirectory* of the monorepo,
   so "protocol as a submodule" is only literally possible if the contracts are their own
   repo. Both the **monorepo** and **`quasar-client`** then submodule `quasar-protocol` at a
   pinned tag — one canonical source, referenced by both, never forked. This also fits the
   end state (the frozen wire contracts are the shared interface between the server and *N*
   clients, independently versioned/taggable, publishable for third-party clients).
   `protocol/` is markdown-only (no compiled imports), so the extraction is build-safe.
   **Sequencing:** merge the P9-01 amendment (#234 / PR #239) into the monorepo first, then
   `git subtree split --prefix=protocol` into `quasar-protocol` (carrying history + the
   amendment), then repoint **both** repos to the submodule. The monorepo repoint is itself
   a frozen-contract-infra change → its own sign-off.

8. **Gamepad: fast-follow, designed-for.** Keyboard/mouse proves the input path in Phase
   9; the core's input model is a **generic input-event enum from day one** so gamepad is
   an additive variant. Gamepad lands when its **`input.md` amendment** (frozen → Opus +
   sign-off) + server-side inputtino injection are done — it is *not* Phase 9 client scope.

9. **Compatibility: additive baseline + a login handshake.** App-store clients can't be
   force-updated, so skew is permanent. Additive-only contracts keep old clients working;
   a **version/capability handshake at login** (riding the existing capability round-trip)
   lets the server **soft-warn** ("update available") and **hard-gate** ("update required")
   the genuinely-incompatible.

10. **Observability parity.** The native client feeds the **live `session_metrics`
    pipeline** (`source: native`) — not just the login capability report — and ports the
    AS10-11 self-classification into the core. Native sessions then get AS10-06 stream-
    health, AS10-11 client-health → eligibility, and admin drill-down **for free**, and
    report *true HW decode* + real jitter-buffer depth the browser can't expose.

## Architecture

```
                    quasar-client repo (separate)
  ┌───────────────────────────────────────────────────────────────┐
  │  Native UI shells (thin)                                        │
  │   SwiftUI (macOS/iOS/tvOS) · Compose (Android) · egui (Win/Lin) │
  │                         │ UniFFI                                │
  │  ┌──────────────────────▼──────────────────────────────────┐  │
  │  │  Shared Rust core (fat, pure where possible)             │  │
  │  │   control-api client (auth/launch) · signaling answerer  │  │
  │  │   input enum+serializer (gamepad-ready) · session FSM    │  │
  │  │   version/capability handshake · health self-classify    │  │
  │  │   latency instrument · capability + live-metrics report  │  │
  │  │  ┌────────────────── media trait ─────────────────────┐  │  │
  │  │  │ transport         decode           present          │  │  │
  │  │  │ libwebrtc         VideoToolbox     Metal (macOS)    │  │  │
  │  │  │ (jitter+GCC)      [FFmpeg later]   [per-platform]   │  │  │
  │  │  └─────────────────────────────────────────────────────┘  │  │
  │  └──────────────────────────────────────────────────────────┘  │
  │  protocol/  ← git submodule, pinned to a contract version tag   │
  └───────────────────────────────────────────────────────────────┘
        │ unchanged frozen contracts (signaling/input/control-api)
        ▼
  control-plane (Go)  ──signaling relay──  node-agent (Rust) webrtcbin sender
                                            [SERVER UNCHANGED]
```

## Scope — macOS Phase 9 (definition of done)

A macOS user **downloads a notarized `.dmg`, logs in, browses, launches with profile
selection, and plays one app with keyboard/mouse at parity-or-better latency than the
browser**, with the native capability report landing in `user_devices`, live metrics
flowing (`source: native`), and reconnect / host-lost handled gracefully.

In scope: login + **Keychain** token storage + refresh; app library + search + detail;
launch (profile select + the real state machine — queued / no-host / quota / host-lost /
failover); play (video + audio + kb/mouse input, fullscreen, **Metal present**); reconnect
on transient drop; **native capability report** (Phase 9 is its first producer); **live
metrics + health parity** (`source: native`, classification in core); latency HUD (reuse
the spike's `latency.rs`); server-URL setting; notarized `.dmg` distribution.

## Out of scope (here)

- **Custom UDP transport** (deferred; invariant-#3 slot reserved — #193/#227).
- **Gamepad** input + its `input.md` amendment (fast-follow; designed-for, not built).
- **Auto-update (Sparkle)** and **Mac App Store** build (fast-follow).
- **iOS / Android / Windows / Linux** shells (fast-follow on the same core).
- **FFmpeg decoder factory** (the HEVC/AV1/Linux expansion lever, not H.264 Phase 9).
- Any **server / node-agent** media-path change — Phase 9 is client-only.

## Contract amendments (additive; Opus + human sign-off; in monorepo)

All additive — they change no existing shape, the documented exception in
`control-api.md §Authorization`. Still want sign-off.

- `control-api.md`: **`min_client_version`** + `latest_client_version` on the login
  response (version gate; enforcement is P9-08).
- `control-api.md`: the live metrics ingest accepts **`source: native`** (same shape the
  browser posts; optional `client` discriminator on the stats POST).
- `schema.md`: the `session_metrics.source` `CHECK` widens to include `'native'` —
  **migration 0014**, which **lands in P9-07** (the producer), making P9-07 DB-touching.
  The version-handshake fields and the capability blob need **no** migration.
- The capability **ingest already exists** (`sanitize.go`, AS10-12) — no change.
- *(Deferred, later phases)* `input.md` gamepad variant; `native-client.md` HEVC/AV1 fields.

## Dependencies / sequencing

- **Prelude-first, scaffolding-parallel.** The tiny signed-off contract prelude lands in
  the monorepo and tags a **contract version**; client-repo scaffolding (repo, Rust
  workspace, submodule pin, the libwebrtc-binding spike) runs **in parallel** — only the
  version-handshake + native-metrics *features* wait on the tag.
- **Vertical slice before breadth.** Build the thinnest end-to-end path first — *log in →
  list → launch → play (kb/mouse) → report metrics* — so the riskiest integration
  (libwebrtc against your server) is proven early, not deferred to the end.
- **First code = the libwebrtc-binding feasibility spike** — the one thing that could still
  invalidate the transport choice (LiveKit crate platform matrix, H.264 `main`/`high`
  decode, and **`VideoDecoderFactory` injection** for the future FFmpeg swap).
- **Networking edge (Phase 8 / TURN-relay) is the prerequisite for native clients over the
  open internet.** Phase 9 validates on LAN/VPN (aux-infra/lab-host); real internet reach waits
  on the relay edge. macOS-first DoD is LAN/VPN — an honest carry-forward, not a phase
  blocker.

## Test strategy (three-tier)

1. **Pure-core unit tests** — protocol serialization, input enum, session FSM, handshake,
   health classification — `cargo test` in cloud CI on every platform target + cross-
   compile checks. The bulk of the logic, testable for free.
2. **Headless live-acceptance harness** — port the spike's `--no-window` / `--json` /
   `--metrics-out` / `--snapshot-dir` affordances; run against **aux-infra/lab-host** from a real
   host (self-hosted runner / Mac). The latency instrument (**g2g p50 *and* p95**, present
   σ) is the regression gate, with a **named p95 threshold** so the present-path tail that
   bit the spike can't silently return.
3. **UI shell smoke** (XCTest etc.) — light, deferred.

## Proposed ticket breakdown

Model tier per ticket follows `CLAUDE.md` (Opus for the latency path / contracts / WebRTC
integration; Sonnet for shell + well-specced features).

| # | Ticket | Repo | Tier | Depends on |
|---|---|---|---|---|
| P9-01 | **Contract prelude** — additive `control-api.md` (`min-client-version`, `source: native` metrics) + version tag | monorepo | **Opus + sign-off** | — (blocks P9-07/08) |
| P9-02 | **`quasar-client` repo scaffold** — Rust workspace, `protocol/` submodule pin + drift check, CI (fmt/clippy/test, cross-compile) | client | Sonnet | parallel |
| P9-03 | **libwebrtc-binding feasibility spike** — LiveKit crate go/no-go: platform matrix, H.264 `main`/`high`, `VideoDecoderFactory` injection | client | **Opus** | P9-02 · **first code; gates P9-05** |
| P9-04 | **Shared core skeleton** — control-api client, signaling answerer, input enum+serializer (gamepad-ready), session FSM, UniFFI boundary | client | Opus | P9-02 |
| P9-05 | **Media trait + macOS impl** — libwebrtc transport + VideoToolbox decode + Metal present behind the trait (the "it plays" slice) | client | **Opus** | P9-03, P9-04 |
| P9-06 | **SwiftUI shell** — login+Keychain, library+search, launch (profile + state machine), play view, settings, latency HUD | client | Sonnet | P9-04, P9-05 |
| P9-07 | **Capability report + live metrics + health self-classification** (`source: native`, in core) + **migration 0014** (`source` CHECK widen) + stats-handler mapping | **both** | Sonnet (DB-touching) | P9-01, P9-04 |
| P9-08 | **Version/capability handshake** — soft-warn + hard-gate, wired client + server | both | Opus | P9-01, P9-04 |
| P9-09 | **Headless acceptance harness + latency regression gate** (g2g p50/p95, present σ) vs aux-infra/lab-host | client | Sonnet | P9-05 |
| P9-10 | **Distribution** — notarized `.dmg`, hardened runtime/entitlements (Sparkle auto-update = fast-follow) | client | Sonnet | P9-06 |

## Decisions captured (carried from the stub, still valid)

- **Transport is an interface** (invariant #3): `webrtcbin` is the server's transport #1;
  the native UDP transport is the reserved #2. No compositor/encoder change to add it.
- **Protocol docs enable third-party clients** even though Phase 9 ships first-party — the
  community-SDK surface is a natural later opening once the contracts have a native consumer.
- **Resume / move-my-session to another device** is a natural feature for native clients +
  Phase 5 persistent state — a candidate for a later native-client phase (needs the
  mid-session reconnect path sketched in `signaling.md`).
