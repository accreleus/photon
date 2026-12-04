# P9-01 🔒 — Contract prelude (version gate + native metrics source)

> **SUPERSEDED** — predates the native client architecture reset (2026-09-02). See [../spec/native-client-architecture-reset.md](../spec/native-client-architecture-reset.md) for the current architecture and plan.

- **Tier:** **Opus** — frozen-interface amendment; requires Opus + **explicit human
  sign-off** before any dependent ticket builds. Tags the **contract version** the
  client repo's submodule pins to.
- **Depends on:** the P4-01 / P5-01 amendment pattern (precedent).
- **Touches:** `protocol/control-api.md` + `protocol/schema.md` (documentation only — no
  code in this ticket). **`protocol/signaling.md`, `protocol/input.md`,
  `protocol/native-client.md`, `protocol/agent-api.md` are explicitly NOT changed** —
  record that fact in the amendment text.

## Read first
- `CLAUDE.md` — frozen-interfaces rule + the additive, admin-gated exception.
- `docs/phase9/P9-00-overview.md` — the design stance this freezes.
- `protocol/native-client.md` + `control-plane/internal/devices/sanitize.go` — confirm
  the AS10-12 capability ingest already exists (no change), and that the new fields ride
  the existing `user_devices.capabilities` JSONB (no migration).
- The live-metrics ingest surface (Phase 4 `session_metrics`, `source: browser`) — the
  amendment adds `source: native` as an accepted value of the **existing** shape.

## What to specify (contract text only — additive)
- `control-api.md`: **`min_client_version`** field on the login/handshake response — the
  floor the server will hard-gate below, plus a `latest_client_version` advisory for the
  soft-warn. Document the semantics (old client always works unless below the hard floor;
  see P9-08).
- `control-api.md`: the per-session metrics ingest **accepts `source: native`** — same
  field shape the browser posts (`glass_to_glass_ms`, `present_interval_sd_ms`,
  `decode_ms`, `jitter_buffer_ms`, plus the native-only `decode.<codec>.hw` already in
  `native-client.md`). No new endpoint; an optional `client` discriminator (`"browser"`
  default | `"native"`) sets the persisted `source` — a *label*, not access control.
- `schema.md`: the `session_metrics.source` `CHECK` widens to include `'native'`.
- Migration footprint: the **version-handshake fields need no migration** (login req/resp
  only, no storage); the **capability blob needs none** (rides `user_devices.capabilities`
  JSONB). The **`source` CHECK widening IS a migration (0014)** — schema.md's enum
  convention ("a CHECK swap is a plain migration") — and it **lands in P9-07** (the native
  producer), not this contract-only ticket. So P9-07 is **DB-touching** (`go-test-db` + the
  never-roll-back rule).
- State explicitly: **agent-api unchanged**; gamepad (`input.md`) and HEVC/AV1
  (`native-client.md`) are **deferred**, not part of this prelude.

## Acceptance
- Amendment text merged into `control-api.md` with the standard amendment header (date,
  phase, "additive only", contracts-unchanged record).
- A **version tag** cut on the monorepo that the client submodule will pin to.
- **Human sign-off recorded on the PR before merge.**
- No code.
