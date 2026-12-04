# P9-08 — Version / capability handshake (soft-warn + hard-gate)

> **SUPERSEDED** — predates the native client architecture reset (2026-09-02). See [../spec/native-client-architecture-reset.md](../spec/native-client-architecture-reset.md) for the current architecture and plan.

- **Tier:** Opus — compatibility policy that must hold for an un-force-updatable fleet;
  spans client + server.
- **Depends on:** P9-01 (signed off — `min_client_version`), P9-04 (core).
- **Touches:** `quasar-client/core` + `control-plane` (the gate enforcement).

## Read first
- `docs/phase9/P9-00-overview.md` §9 — additive baseline + handshake; soft-warn vs hard-gate.
- `protocol/control-api.md` — the P9-01 `min_client_version` / `latest_client_version`
  response fields.
- `control-plane/internal/auth/` + login handler — where the handshake response is built;
  the existing capability round-trip the version fields ride on.

## Scope
- **Client**: send `client_version` + `contract_version` (the pinned submodule tag) at
  login, alongside the capability report. On response: if below `min_client_version` →
  **hard-gate** (block with an "update required" screen); if below `latest_client_version`
  → **soft-warn** (non-blocking "update available"); else proceed.
- **Server**: populate `min_client_version` / `latest_client_version` from config; reject
  (well-typed error) a launch/auth from a client below the hard floor. Old clients at/above
  the floor are unaffected — **additive baseline preserved** (no removed fields).
- Config knob for the floor (operator-settable), defaulting permissive.

## Acceptance
- `go-test-db` green: a below-floor client is hard-gated (typed error); an at-floor client
  proceeds; a below-latest-but-above-floor client proceeds (server records nothing
  blocking); a client sending no version (legacy) still works (additive baseline).
- Client unit tests for the three-way decision (hard-gate / soft-warn / proceed).
- The hard-gate and soft-warn surfaces render in the SwiftUI shell.
