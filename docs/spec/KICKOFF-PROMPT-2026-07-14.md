# Kickoff prompt — execute plan-2026-07-14-client-next.md

Paste the block below into a fresh Claude Code session rooted at
`/Users/dev/code/quasar-client` to begin execution.

---

You are implementing the next wave of the Quasar native client. The **binding plan** is
`docs/spec/plan-2026-07-14-client-next.md` (already critic-reviewed; its "Decisions" section
resolves every open call — do not re-litigate them). The authoritative end-state spec is
`docs/spec/native-client-spec.md`. Read both fully before writing any code, plus `AGENTS.md`
(working contract) and the phase decision logs `docs/spec/phase{1,2,3}-decisions.md` (they
record what is already done — do not redo D3, the evdev table, the FSM overlays, or the
server switcher).

## Ground rules (non-negotiable)
- Never commit or push to `main`. Branch per unit of work (`feat/trackB1-display-pacing`,
  …), PR, separate-lane review (code-reviewer agent or human), merge on green. Test before
  commit; one unit green + committed before the next. After push, verify
  `git ls-remote origin <branch>` == local HEAD.
- `protocol/` is a frozen submodule. Contract changes happen ONLY in `quasar-protocol`
  as additive amendments with human sign-off. The two drafts the plan authorizes
  (app `kind`, gamepad force-feedback) are PROPOSAL PRs there — do not implement
  force-feedback until its sign-off lands.
- Verify with evidence, not claims: `cargo fmt --check`, `cargo clippy -D warnings`,
  `cargo test --workspace`, plus the live checks below. macOS client must be tested in
  **release** builds (debug caps video ~14 fps until Track B2 lands).
- Live rigs: aux-infra (`http://192.0.2.8:8080`, AMD) and lab-host (`http://192.0.2.4:18080`,
  NVENC) via the `qses`/`qstack`/`qnv` skills — `qses run --no-browser --keep` to mint
  sessions; **always `qses stop`** what you start. Measure with the client's own latency
  instrument / P9-09 harness, not the browser peer.
- Visual QA loops (screenshot→compare→tweak) run inside a designer/visual-verdict subagent
  returning verdict + screenshot path only — never in the main thread.
- ≤5 concurrent subagents; cheapest model tier that works.

## Execution order (plan "Decisions" §4)
1. **B1 — display-synced present:** `CADisplayLink`/`CAMetalDisplayLink` +
   `preferredFrameRateRange` pinned to stream fps. Live path is `core/src/media_macos/mod.rs`
   + `metal_render.rs` (NOT `present.rs`, a dead scaffold). Hold queue depth at 3; depth
   re-tune is a separate later A/B.
2. **B2 — GPU YUV→RGB:** zero-copy `CVMetalTextureCache` NV12 + shader, BT.709 limited-range;
   re-run the color verification from `docs/visual-inspection-2026-06-20.md` §2.4.
3. **A2 — codegen spike (parallel):** run typify → openapi-generator → progenitor against
   `/Users/dev/code/quasar/protocol/openapi.yaml` (monorepo copy; the submodule doesn't
   have it yet). Pick the models-only winner; document in a short ADR.
4. **A1 — mirror `openapi.yaml` into `quasar-protocol`** (+ drift guard vs `control-api.md`),
   PR there, then bump this repo's pin (`protocol.pin` + `CONTRACT_VERSION`). Also open the
   two amendment PROPOSAL PRs (app `kind`; force-feedback per spec §5.1 sketch).
5. **C0 — `QuasarTheme` tokens package:** ink scale + violet→cyan spectrum from
   `/Users/dev/code/quasar/design_handoff_quasar/screens/assets/quasar.css`; type = Space
   Grotesk (display, restrained) / SF Pro (UI) / JetBrains Mono (data), bundled fonts;
   4px spacing base, radii, elevation. Dark-first. Native translation rules per plan C0 —
   this is *inspired by* the handoff, not a port of its DOM.
6. **A3–A5** once the pin lands: migrate `core/src/control/` onto generated models (UniFFI
   surface unchanged), add the six missing endpoints (logout, /v1/me, profiles,
   sessions-list, swap, password+forced-relogin), harness contract-validation mode.
7. **C1 — library:** `cover_url` art + gradient-monogram fallback; Continue-playing rail
   (local last-played history now, `GET /v1/sessions` later); Apps/Games/Desktops sections
   (heuristic until `kind` lands); tile = art + title + spec-pill from `display_stream`;
   focus system shared with gamepad nav; ⌘K quick launcher (type-ahead, Enter = launch
   default profile).
8. **C2 — launch flow:** one-interaction launch (Enter/double-click/gamepad-A → recommended
   profile; options surface for tiers, eligibility from `GET /v1/me/profiles`); signature
   quasar-core orb loader driven by real FSM states, aperture into stream; remember
   last-used profile per app.
9. **D1–D3 — gamepad:** `GCController` capture in the shared Apple layer → W3C order → `gp`
   over existing FFI; `controllers[]` in capability report + hot-plug; D-pad/stick library
   nav on C1's focus system (A=launch, B=back, menu=overlay); in-session routing rule with
   reserved local-overlay chord.
10. **C3 — session/system restyle** onto tokens (HUD, overlays, settings, switcher);
    visual-verdict pass per screen.
11. **E — platform prep:** `media_macos`→`media_apple` per the plan's per-file split
    (`audio.rs` needs a per-platform audio-session layer, not a rename); XCFramework script;
    `QuasarKit` shared package + thin macOS target (re-run visual-inspection checklist —
    zero behavior change); CI adds ONLY `aarch64-apple-tvos`(+sim) via tier-3
    `-Zbuild-std`-or-xcodebuild (iOS + Linux already in `ci.yml:56,60`); Linux-shell ADR
    (egui vs Slint vs GTK, decision only).
12. **B3 (standing lane) — stall bug:** systematic-debugging on the 5–10-min freeze;
    instrument the four suspects with distinguishing counters, soak both rigs, fix.
13. **B4/B5:** g2g via `abs-capture-time` — SPIKE FIRST whether libwebrtc 0.3.37 exposes it;
    honest `hdr`/`vrr`/`refresh_hz`; present-drop in stats/HUD; harness gates (σ, drop ≤1%,
    freeze==0 over 30-min soak, g2g p95 once live) on both rigs.
14. **D5 — force-feedback:** only after the amendment PR is human-signed-off.

## Acceptance = the per-track acceptance blocks in the plan. Track anything device- or
sign-off-gated as an explicit OPEN item in a decisions log
(`docs/spec/phase4-decisions.md` style) rather than claiming it done.

Deliverables: merged PRs per unit, updated decisions log, all CI green, live verification
evidence (harness output + rig session ids) quoted in PR descriptions.
