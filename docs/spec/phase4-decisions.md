# Phase 4 — modernisation plan execution log (plan-2026-07-14-client-next.md)

> **SUPERSEDED** — predates the native client architecture reset (2026-09-02). See [native-client-architecture-reset.md](native-client-architecture-reset.md) for the current architecture and plan.

Branch: all work merged to `develop` (policy: `main` = prod, human sign-off only).
Execution model: opus/sonnet executor agents in isolated worktrees, every branch reviewed
in the main session before merge (separate-lane review); review findings fixed on the
branch pre-merge. Full verification (fmt/clippy both configs/tests both configs/shell
typecheck, plus `dev-app.sh` end-to-end builds at C0b and C2) green at every merge.

## Landed (in merge order)

| Unit | Branch | Review finding fixed pre-merge |
|---|---|---|
| C0 theme tokens (dark-first, handoff-derived) | `feat/C0-theme-tokens` | font-availability enumerated per Font construction → static-let cache |
| A2 codegen ADR (typify wins; 3.1 fidelity evidence) | `feat/A2-openapi-codegen-spike` | 48.9k lines of regenerable spike artifacts dropped from history |
| B1 display-synced present (CADisplayLink, 1 frame/vsync, fps-pinned) | `feat/B1-display-pacing` | none blocking; bounded 3-tick catch-up burst noted for rig A/B |
| B2 GPU YUV→RGB (plane-upload + BT.709 shader; zero-copy unreachable in libwebrtc 0.3.37) | `feat/B2-gpu-yuv-convert` | verified tight-pack stride safety; parity test vs CPU constants |
| C1 library (cover art, rail, sections heuristic, focus tiles, ⌘K) | `feat/C1-library-redesign` | `Dictionary(uniqueKeysWithValues:)` trap on duplicate app id → keep-first |
| D1-D2 gamepad capture + controllers[] report | `feat/D1-gamepad-capture` | menu/start was mapping-suppressed → forwarded (games need Start; D4 chord is capture-level) |
| A1 pin bump `p9-02` | `chore/A1-protocol-pin-p9-02` | also repaired stale `protocol.pin` (p9-01/5e2a28b vs gitlink 1a17fa3, from bb675dc) |
| C0b brand fonts bundled (SIL OFL, ATSApplicationFontsPath) | `feat/C0b-bundle-fonts` | — (direct, verified via full dev-app build) |
| A3+A4 typed models + 6 endpoints + CI no-drift gate | `feat/A3-typed-models` | verified gen-api.sh path repo-relative (CI-safe) |
| D3 gamepad UI navigation (repeat FSM, tv-glow) | `feat/D3-gamepad-nav` | 60Hz poll ran with zero controllers → gated on connect/disconnect |
| C2 one-interaction launch + eligibility + orb loader | `feat/C2-launch-flow` | — ; integration commit wired gamepad-A → `quickLaunch` (C2×D3 hook) |

## Decisions of note
- **D-P4-1 (A1):** the "external mirror" blocker was stale — `openapi.yaml` already lived on
  `quasar-protocol` `main`, untagged. Tagged **`p9-02`** at `b0d48d5` and pinned to it.
- **D-P4-2 (fonts):** bundled variable-weight Space Grotesk + JetBrains Mono from
  `google/fonts` (SIL OFL 1.1, licenses committed alongside); registration via
  `ATSApplicationFontsPath`; system-font fallback outside `.app` contexts.
- **D-P4-3 (contract proposals):** opened as **draft PRs, unmerged** — quasar-protocol #9
  (P-APP-KIND) and #10 (P-GP-FF). Each needs its control-plane/agent counterpart; merging
  contract-first would make the contract lie.
- **D-P4-4 (main promotion):** held. Repo policy requires the owner's sign-off, and nothing
  here is rig-verified yet.
- **D-P4-5 (menu button):** the D4 long-press overlay chord must be implemented as a
  capture-level press-duration timer (withhold-then-decide), never as a mapping-level hole.

## Contract discrepancies found (for the conformance pass / quasar-protocol)
- `GET /v1/apps/{id}`: openapi.yaml says `{app}`-wrapped envelope; pre-A3 client decoded
  unwrapped. Client kept behavior-preserving decode; one of the two is wrong — verify live.
- Swap success status: openapi.yaml `200` vs control-api.md prose `202`. Client accepts both.

## OPEN — rig + eyes (single live session can clear all of these; use release builds via
`scripts/dev/dev-app.sh`, sessions via `qses run --no-browser --keep`, ALWAYS `qses stop`)
1. B1: ProMotion locks to 60 (no rate-hunt), HUD pacing row ≈1.00 frames/tick, low idle share.
2. B2: color re-verification (visual-inspection §2.4 procedure) + present_cpu_p50/p95 drop vs
   the 4.3 ms CPU convert; `QUASAR_GPU_CONVERT=off` A/B.
3. B3: stall-bug soak (5–10 min freeze, watchdog logs + freeze_count correlation) — both rigs.
4. C0/C1/C2 visual pass (designer/visual-verdict subagent vs handoff refs): tokens, library,
   orb loader, aperture, eligibility sheet, brand fonts rendering.
5. D1-D3 hardware pass: real pad drives a game (`gp`), controllers[] lands in the capability
   row, library nav + A/B/menu, two-pad `player` routing.
6. A5: live contract conformance (incl. the two discrepancies above).
7. Audio listen-test (Phase 1 leftover — still the one manual gate there).

## Remaining tracks (not started, by design)
- B4/B5: g2g via `abs-capture-time` (spike whether the binding exposes it), honest hdr/vrr,
  harness gates — after the rig session baselines.
- C3: session/system restyle onto tokens (HUD rows for pacing/present-cost exist; full
  restyle pending).
- D4 (chord), D5 (force-feedback — gated on quasar-protocol #10 sign-off).
- Track E: platform prep (media_apple split, XCFramework, QuasarKit, tvOS CI, Linux ADR).
