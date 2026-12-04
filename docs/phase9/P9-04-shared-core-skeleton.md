# P9-04 — Shared Rust core skeleton

> **SUPERSEDED** — predates the native client architecture reset (2026-09-02). See [../spec/native-client-architecture-reset.md](../spec/native-client-architecture-reset.md) for the current architecture and plan.

- **Tier:** Opus — defines the seams every shell + platform inherits (UniFFI boundary,
  input model, session FSM). Get the abstractions right once.
- **Depends on:** P9-02. (Handshake + native-metrics *features* wait on P9-01's tag; the
  skeleton's traits do not.)
- **Touches:** `quasar-client/core` only. Server unchanged.

## Read first
- `protocol/control-api.md` (auth/launch), `protocol/signaling.md` (answerer message
  flow), `protocol/input.md` (wire format) — via the submodule.
- `spike/native-client/src/` — `signaling/` (frozen wire copy + REST + answerer WS loop),
  `input.rs` (GstNavigation→input.md mapping), `latency.rs` (T7 overlay decode). Port the
  *logic*, not the GStreamer coupling.
- `web/src/` session state handling — the client-facing states (queued / no-host / quota /
  host-lost / failover) the FSM must mirror.

## Scope (pure where possible — this is the cloud-CI-testable bulk)
- **control-api client**: login → bearer, token refresh, app list/search, launch (profile
  select), session poll. No I/O hardcoding — inject an HTTP transport so it's testable.
- **signaling answerer**: `signaling.md` WebRTC answerer loop (offer/answer/ICE relay) as
  a transport-agnostic state driver (the actual libwebrtc wiring lands in P9-05 behind the
  media trait).
- **input**: a **generic `InputEvent` enum** (key/pointer now; **reserve an additive
  gamepad variant**) + a serializer to `input.md`. No platform capture here.
- **session FSM**: the lifecycle incl. reconnect-on-transient-drop and host-lost/failover
  transitions, as a pure state machine with unit tests.
- **media trait**: declare the `transport` / `decode` / `present` seams (impls in P9-05).
- **UniFFI boundary**: expose the core to Swift/Kotlin; generate + smoke-test bindings.

## Acceptance
- `cargo test` green: control-api client (mocked transport), input serialization round-
  trips, session FSM transition table incl. reconnect + host-lost, signaling answerer
  state driver.
- UniFFI bindings generate for Swift (macOS) and at least smoke-compile.
- No libwebrtc dependency yet (the trait is declared, not implemented).
