# P9-07 — Capability report + live metrics + health self-classification

> **SUPERSEDED** — predates the native client architecture reset (2026-09-02). See [../spec/native-client-architecture-reset.md](../spec/native-client-architecture-reset.md) for the current architecture and plan.

- **Tier:** Sonnet — well-specced against existing contracts; classification logic mirrors
  AS10-11. (DB-touching — keep the migration trivial; escalate if it isn't.)
- **Depends on:** P9-01 (signed off — `source: native` + capability fields), P9-04 (core).
- **Touches:** `quasar-client/core` **and** `control-plane` — **migration 0014** widens the
  `session_metrics.source` `CHECK` to include `'native'`, and the `POST
  /v1/sessions/{id}/stats` handler maps the optional `client: "native"` discriminator to
  `source='native'`. **DB-touching: `go-test-db` is required, and the never-roll-back rule
  applies** (don't deploy a stack to this branch then revert below 0014).

## Read first
- `protocol/native-client.md` — the capability/certification report shape (Phase 9 is its
  **first real producer**).
- `web/src/.../clientHealth.ts` (AS10-11) — the self-classification model to port
  (`smooth` / `decode_degrading` / `presentation_degrading` / `backgrounded_or_hidden` /
  `client_unsupported`; `is_hidden` checked first; recovery-on-success; **never drives
  ABR**).
- The Phase 4 `session_metrics` ingest (`source: browser`) — the same shape with
  `source: native`.

## Scope (in the shared core, so all platforms inherit it)
- **Capability report**: build the `native-client.md` report at login — including the
  native-only truths the browser can't expose (`decode.<codec>.hw` true HW-decode flag,
  real `jitter_buffer_ms`, `render_path = "libwebrtc+videotoolbox+metal"`). POST to the
  existing ingest.
- **Live metrics**: stream per-session `glass_to_glass_ms` (p50+p95), `present_interval_sd_ms`,
  `decode_ms`, `jitter_buffer_ms` to the metrics ingest as **`source: native`**.
- **Health self-classification**: port the AS10-11 state model into the core; emit the
  client health class; **must not drive ABR** (server-side concern); recovery-on-success.

## Acceptance
- A native session produces: a capability row in `user_devices` (with `hw=true` where
  true), live `session_metrics` rows tagged `source: native`, and a health class visible
  to the AS10-06/AS10-11 machinery (admin drill-down shows the native session like a
  browser one).
- Unit tests for the classification state transitions (hidden-first, recovery, never-ABR).
- **`go-test-db` green** incl. migration 0014 applied and a `source='native'` row accepted
  by the stats handler (and rejected when the `client` discriminator is an unknown value).
