# P9-09 — Headless acceptance harness + latency regression gate

> **SUPERSEDED** — predates the native client architecture reset (2026-09-02). See [../spec/native-client-architecture-reset.md](../spec/native-client-architecture-reset.md) for the current architecture and plan.

- **Tier:** Sonnet — ports established spike affordances into a structured gate.
- **Depends on:** P9-05 (media path to drive).
- **Touches:** `quasar-client/harness`. Runs against live aux-infra/lab-host from a real host.

## Read first
- `spike/native-client/` — the `--no-window` / `--json` / `--metrics-out` /
  `--snapshot-dir` affordances to port; `RESULTS.md` for the numbers + methodology.
- `deploy/run-*.sh` + the `qses` skill — the existing acceptance-script + live-drive model
  (the harness is the native analog; live drives originate on aux-infra).
- `docs/phase9/P9-00-overview.md` §test strategy — the three tiers; the p95 named gate.

## Scope
- A headless CLI that: logs in, launches (by profile), connects, plays N seconds, and
  emits a **structured JSON report** (g2g p50 **and p95**, present σ, decode_ms, fps,
  first-IDR latency, one-offer check) + optional PNG snapshots (so a headless agent can
  Read frames).
- A **regression gate**: fail the run if **g2g p95** exceeds a named threshold or present
  σ exceeds the #108 healthy bound — so the spike's present-path tail can't silently
  return. Degraded-but-expected (shaped) paths warn, not fail (the AS10-07 lesson:
  derive exit from the JSON verdict, not from any single shaped sample).
- Wire it to run against **both** aux-infra (VA) and lab-host (NVENC).

## Acceptance
- One command produces a pass/fail JSON report on a clean LAN path on both stacks.
- The p95 gate is enforced and documented (the threshold lives in the harness).
- Snapshots land in `--snapshot-dir` and decode the latency overlay correctly.
