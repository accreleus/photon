# Native Client — Next-Phase Plan (2026-07-14)

**Status:** PLAN — nothing here is implemented. Companion to `native-client-spec.md` (the
authoritative end-state spec); this plan sequences the *next* wave of work driven by four
operator asks plus multi-platform repo prep. Where this plan and the spec overlap
(gamepad = spec Phase 5, platform reach = spec Phase 6), this plan refines, not replaces.

**Operator asks:**
1. Adopt the OpenAPI contract recently landed in the Quasar monorepo.
2. Buttery-smooth streaming.
3. UI polish — library optimized for finding + fast-launching apps/games/desktops;
   Quasar design-handoff *inspired*, not copied.
4. Gamepad support.
5. Prep the repo for Linux / iOS / tvOS (etc.) builds later.

**Grounding (recon, 2026-07-14):**
- OpenAPI: `quasar` monorepo `protocol/openapi.yaml` — hand-authored **OpenAPI 3.1**, frozen
  artifact ("faithful machine rendering of control-api.md; control-api.md stays authoritative"),
  guarded by a route-coverage drift test (`openapi_drift_test.go`) and a live conformance
  harness (`deploy/apitest`). The web client already generates TS types from it
  (`openapi-typescript` → `web/src/api/schema.d.ts`, committed). 57 REST paths + 2 WS stubs.
- This repo's `protocol/` submodule pin (`1a17fa3`, LP-SEC-01) **predates** `openapi.yaml` —
  the file is not present in `protocol/` here yet.
- Streaming: present queue depth 3 landed (`fa57b8f`); jitter-buffer + freeze stats in HUD
  (`b09a702`); remaining: CPU YUV→BGRA convert (~4.3 ms release), no display-link pacing
  (ProMotion rate-hunting, ~3 fps present deficit), mid-session freeze bug
  (visual-inspection 2026-06-20, unresolved), g2g unmeasured (modern path =
  `abs-capture-time` RTP header ext per phase2-decisions, not the stale luma overlay).
- UI: stock SwiftUI, hardcoded system styles, `cover_url` ignored (SF Symbol placeholder),
  flat grid, no categories, no design tokens, no gamepad code anywhere
  (`InputCapture.swift` = keyboard+mouse only).
- Contract gap: app objects carry `cover_url` + `display_stream` but **no kind/category/tags**
  field — apps-vs-games-vs-desktops segmentation needs an additive contract proposal.

Tracks are independently landable and PR'd per the git working contract (branch per track,
review lane, merge on green). Suggested order below; A and B can run in parallel; C depends
on nothing but benefits from A (typed models) and D (focus navigation is designed once).

---

## Track A — OpenAPI adoption

**Goal:** the hand-rolled `core/src/control/model.rs` request/response structs are replaced by
types generated from the pinned `openapi.yaml`, so the client can never silently drift from the
contract, and the not-yet-implemented endpoints (spec §2.1 ❌/◑ rows) become cheap to add.

**Decision (recommended): types-only generation, keep the thin hand-rolled transport.**
- The core is deliberately networking-light and each shell may own transport (spec §1); a fully
  generated client (e.g. `progenitor`) would weld a reqwest stack into the core and fight the
  UniFFI boundary. Generate **models + endpoint metadata only**; keep `Client::send`.
- Tooling: evaluate in this order — (1) Oxide `typify` on the schemas (it consumes
  JSON-Schema 2020-12, which *is* OpenAPI 3.1's dialect — strongest first bet for models-only),
  (2) `openapi-generator` `rust` models-only, (3) `progenitor` if its output proves cleanly
  separable. Spike each against the real `openapi.yaml` (3.1 support is the discriminator);
  if all fail on 3.1, a checked-in `3.1→3.0` downconvert step is the documented fallback, or
  we hand-maintain with a **schema-diff CI gate** instead.
- *Why generate from the rendering at all:* `openapi.yaml` is derived from the authoritative
  `control-api.md`, so generating from it adds a drift surface — accepted because the mirror
  carries the drift guard (step 1) and machine-checkable types beat hand-transcribed prose;
  the schema-diff fallback exists if tooling disappoints.
- Generated code is **committed** (matches web's convention) into a new `core/src/api/` module
  or a sibling `api-types` crate; a `scripts/codegen/gen-api.sh` regenerates; CI fails if regeneration
  produces a diff (same pattern as the monorepo drift test).

**Steps:**
1. **[EXTERNAL BLOCKER]** `openapi.yaml` lives only in the monorepo today; mirroring it into
   `quasar-protocol` is a prerequisite done in *that* repo (it is a frozen-interface artifact
   and belongs with the contracts). The mirror must carry a **drift guard** — the monorepo's
   `openapi_drift_test.go` protects yaml↔router, but nothing protects the mirrored copy from
   going stale against `control-api.md`; port/CI-check that too. Then bump this repo's
   `protocol/` pin + `protocol.pin` + `CONTRACT_VERSION`. Steps 3–5 wait on this; step 2 does
   not.
2. Codegen spike **(unblocked entry point — run it against the monorepo's
   `quasar/protocol/openapi.yaml` directly)**; pick tool; wire `scripts/codegen/gen-api.sh` + CI
   no-diff gate once the pin lands.
3. Migrate `core/src/control/` to the generated models behind the existing method surface
   (login, list_apps, get_app, launch, get_session, delete_session, post_devices, post_stats).
   No FFI shape change — UniFFI types stay hand-curated (generated types are internal).
4. Fill the contract-coverage gaps from spec §2.1 now that they're typed for free:
   `POST /v1/auth/logout`, `GET /v1/me`, `GET /v1/me/profiles` (drives the launch-modal tier
   eligibility UI in Track C), `GET /v1/sessions` (list), `POST /v1/sessions/{id}/swap`,
   `POST /v1/me/password` (+ forced re-login).
5. Conformance: add a harness mode that validates live responses against the pinned spec
   (mirror of monorepo `deploy/apitest`, or shell out to it if reachable), run in the P9-09 lane.

**Acceptance:** generated models pinned to the submodule spec with a no-drift CI gate;
`control/model.rs` hand-rolled response structs deleted; the six missing endpoints implemented
+ unit-tested; harness passes contract validation against a live rig.

**Risk:** OpenAPI 3.1 Rust tooling immaturity (mitigated by the spike-first step and the
schema-diff fallback); pin bump pulls in unrelated contract motion (LP-SEC-01 already absorbed).

---

## Track B — Streaming smoothness ("buttery")

**Goal:** no perceptible judder, stall, or drift over a ≥30-minute session on both rigs
(aux-infra/AMD, lab-host/NVENC), with harness-enforced numbers, not vibes.

**Workstreams (ordered by expected perceptual payoff):**

1. **Display-synced present (the big one).** Today Metal `presentDrawable`+`commit` free-runs
   with no vsync relationship; ProMotion panels rate-hunt (~3 fps present deficit persists at
   queue depth 3). Move the present worker onto a **`CADisplayLink` / `CAMetalDisplayLink`**
   paced loop (macOS 14+/iOS 17+/tvOS 17+ — purpose-built for `CAMetalLayer` pacing and
   portable to every Apple target Track E enables; **not** `CVDisplayLink`, which is
   macOS-only and deprecated on 14+) with `preferredFrameRateRange` pinned to the stream fps
   (60) so the panel locks instead of hunting. This pacing code is destined for the shared
   Apple layer (E3), which hard-forces the portable API choice.
   Ship pacing with the queue default **held at 3**; re-tuning depth is a *separate,
   subsequent* A/B (one variable at a time, per the D19 discipline) via
   `QUASAR_PRESENT_QUEUE`. *Dependency note:* host-side quasar#227 (Periodic Intra-Refresh)
   will shrink delivery bursts; don't block on it — pacing is client-correct regardless —
   but re-tune depth after it lands.
   *(Live present path is `media_macos/mod.rs` + `metal_render.rs`; `present.rs` is the old
   P9-05 scaffold — don't touch it by mistake.)*
2. **GPU YUV→RGB.** The CPU convert (4.3 ms release / 40 ms debug, `metal_render.rs`) burns a
   quarter of the 16.6 ms budget and is why debug builds cap at ~14 fps (memory note). Replace
   with zero-copy `CVMetalTextureCache` NV12 planes + a fragment/compute shader (BT.709
   limited-range, matching the verified-correct CPU math). Acceptance includes a color
   re-verification pass (visual-inspection 2.4 procedure).
3. **Stall bug to root cause.** The 5–10-min full freeze (visual-inspection, unresolved) is a
   smoothness ceiling until explained. The stall watchdog (5 s) now logs; instrument the four
   suspects (ICE/DTLS re-key, VT backpressure, Metal drawable timeout, channel backpressure)
   with distinguishing counters, soak on both rigs, fix what falls out. Treat as
   `systematic-debugging` lane with its own issue.
4. **Honest measurement.** (a) Wire **g2g via `abs-capture-time`** (the contract-blessed path;
   the overlay instrument is dead — spec §4.3 language is stale per phase2-decisions).
   ⚠️ *Spike first:* it is unverified whether our libwebrtc binding (0.3.37) exposes per-frame
   `abs-capture-time` to the app layer — if not, g2g needs another mechanism and the B5 g2g
   gate stays dormant longer.
   (b) Surface present-stage drop rate in stats/HUD (today stderr-only). (c) Populate
   `display.vrr`/`hdr`/`refresh_hz` from real `NSScreen`/`CADisplayLink` queries (spec §4.2)
   — required anyway for pacing decisions.
5. **Harness gates.** Extend P9-09: present-interval σ ceiling, present-drop-rate ceiling,
   freeze-count==0 over an N-minute soak, g2g p95 gate un-dormant once (4a) lands. Gates run
   against both rigs.

**Acceptance:** 30-min soak on both rigs with zero freezes, present-drop ≤1%, panel locked
(no rate-hunt), present-interval σ within gate; g2g p50/p95 reported live in HUD and in
`POST /v1/sessions/{id}/stats`; debug-build fps cap eliminated (GPU convert).

**Scope note:** "buttery" here = the **video present path**. Audio glitch/AV-sync was Phase 1's
lane and its runtime listen-test remains the open manual gate there — called out so the
operator isn't surprised that Track B doesn't touch audio.

---

## Track C — UI: the Quasar-native redesign

**Goal:** a launcher that makes *find → launch* feel instant, reads unmistakably as Quasar,
and is built on tokens so iOS/tvOS reuse it (Track E). Handoff
(`quasar/design_handoff_quasar`) is the **inspiration**: adopt its token *system*, brand
spectrum, and flow grammar — not its web DOM.

### C0 — Design foundation (tokens first)
- `QuasarTheme` Swift package (Track E extracts it later): color tokens (ink scale `#08080c…#262635`,
  violet→cyan brand spectrum `#6A45F5→#00C0FF`, state colors), type roles (display: Space
  Grotesk, ui: Hanken Grotesk or SF Pro if licensing/perf prefers native, mono: JetBrains Mono
  — bundled, not Google-Fonts), spacing (4 px base), radii, elevation/glow. Dark-first;
  light theme deferred (handoff defines it; native client ships dark like the loaders).
- **Native translation rules** (the "inspired not copied" contract): SwiftUI materials replace
  CSS glass; `focusable`/`focusEffect` replace CSS focus rings; hover-lift becomes subtle
  scale+shadow; respect `Reduce Motion`/`Increase Contrast`. macOS stays a *Mac app* —
  standard window chrome, menu bar, ⌘-shortcuts — wearing Quasar's palette and type.
- **Signature element (one, spent deliberately):** the **quasar-core loader** — the glowing
  gradient orb + accretion ellipse from `loading.html` — as the connection/launch identity
  moment, collapsing into the live stream (the handoff's `loading-to-stream` aperture). The
  rest of the chrome stays quiet and disciplined.

### C1 — Library: find fast
- **Cover art:** load `cover_url` (already in the contract, currently ignored) with async
  image + gradient-monogram fallback (handoff `.mono-tile.grad`).
- **Sectioning:** "Continue playing" rail — **interim: local last-played history only** (no
  Track A dependency); upgrade to server truth when `GET /v1/sessions` lands (A step 4).
  Then sections by kind: **Apps / Games / Desktops**.
  ⚠️ **Contract PROPOSAL (additive):** app object gains `kind: "app"|"game"|"desktop"` (or
  `tags[]`). Until signed off, ship a client-side heuristic/manual grouping behind the same
  UI so the design isn't blocked; swap the data source when the field lands.
- **Tile:** cover art (~16:10), title, spec-pill (from `display_stream`: res/fps), hover lift,
  focus ring (gamepad/keyboard — same focus system Track D navigates).
- **Search:** existing filter, restyled as the widening pill; plus a **⌘K quick launcher**
  (type-ahead over the library, Enter = launch with default profile) — the single biggest
  "quick to launch" win for keyboard users.

### C2 — Launch flow: launch fast
- **One-interaction launch:** Return/double-click/gamepad-A on a tile launches with the
  server-recommended profile immediately. The tier selector moves to an *optional* detail
  surface (long-press / right-click / "Options…" ), not a mandatory modal — this inverts the
  handoff's modal-first flow deliberately for speed; the modal remains for first-launch of an
  app (no remembered profile) and shows per-tier **eligibility** from `GET /v1/me/profiles`
  (Track A) with reasons, echoing the handoff's device-capability check.
- **Loader:** the C0 signature orb + staged status copy driven by the real FSM states
  ("Queued… Allocating GPU… Establishing stream…"), progress = state transitions, dark-locked,
  then the aperture-to-stream handoff.
- Remember last-used profile per app (local).

### C3 — In-session + system surfaces
- Restyle the HUD/status overlays and FSM state screens (already state-specific after P3) onto
  the token system: auto-hiding top bar, connection-quality glyph, mono live stats, capture
  toggle, stop control (handoff `session-overlay.html` grammar).
- Settings/server switcher/account restyle on the same tokens.
- **Verification:** designer/visual-verdict subagent loop per screen against handoff refs
  (inspiration fidelity, not pixel parity), plus the release-build live check on aux-infra.
  Screenshot iteration stays out of the main lane per operating policy.

**Acceptance:** tokens package with zero hardcoded colors/fonts left in views; cover art +
sectioned library + rail; ⌘K launcher; one-interaction launch path measured (tile-focus →
first-frame with no extra required clicks); signature loader; all screens pass a
visual-verdict review; Reduce Motion respected.

---

## Track D — Gamepad (spec Phase 5, refined)

Spec §5.1 stands: capture + capability report first (no contract change), force-feedback after
the `input.md` amendment sign-off. Refinements from this plan:

1. **Capture:** `GameController` framework (`GCController` — works on macOS/iOS/tvOS, so the
   code lands in the shared Apple layer, not macOS-only): map to W3C Standard Gamepad order,
   emit `gp` state-on-change over the existing FFI input path (`core/src/input.rs:137-145`
   wire shape is done + tested).
2. **Capability report:** populate `controllers[]{type,rumble,haptics,player}` from connected
   pads; hot-plug updates.
3. **UI navigation (new, ties to Track C):** the same focus system that styles tiles gives
   **D-pad/stick navigation of the library + overlays** (handoff `library-tv.html` grammar —
   focused tile glow). Gamepad-A = launch, B = back, menu = overlay. This is the tvOS
   navigation model landing early on macOS.
4. **In-session routing rule:** when captured, gamepad state goes to the stream (`gp`), except
   a reserved chord (e.g. long-press menu/PS) toggles the local overlay — define once, reuse
   on tvOS.
5. **Force-feedback:** unchanged from spec — amendment PROPOSAL (rumble/haptic host→client
   messages) needs Opus + human sign-off in `quasar-protocol` before implementation;
   actuation via `CHHapticEngine`/`GCDeviceHaptics`.

**Acceptance:** spec §5.1 v1 acceptance (report, `gp` drives game, two-pad routing) **plus**
full library→launch→play→quit loop completed with a controller only, keyboard untouched.

---

## Track E — Multi-platform repo prep (Linux / iOS / tvOS / …)

**Goal:** the *repo* is shaped so standing up a new shell is additive — no refactors first.
This track is prep only; iOS/tvOS product work remains spec Phase 6.

1. **Core portability audit:** rename/gate `core/src/media_macos/` → `media_apple/` with a
   **per-file split enumerated up front** (two engineers will otherwise draw the line
   differently): VideoToolbox decode, Metal render, SDP/signaling glue → apple-generic;
   `audio.rs` is **not** a pure rename — `CoreAudioSink` drives the macOS default-output
   `AudioUnit` (`audio.rs:175-178` is `#[cfg(target_os = "macos")]`), while iOS/tvOS need
   `RemoteIO` + `AVAudioSession` category/activation, so budget a per-platform audio-session
   layer; the `NSView`/layer mount stays per-platform. Feature flags per platform
   (`media-apple`, future `media-linux`).
   **Audio-PC status (corrected against phase1-decisions):** the pure-FSM `pc` lift is
   **done** (D3: `PeerConnectionId`, `SignalingDriver::for_pc`, +4 tests). The remaining item
   is D4 — adopting the impure `handle_audio_signal` (`media_macos/mod.rs:745+`) onto the
   audio `SignalingDriver` — which is **device-gated**: do it only against a live host, never
   blind.
2. **XCFramework pipeline:** `scripts/build-xcframework.sh` producing a
   `QuasarClientCore.xcframework` (macOS universal + `aarch64-apple-ios` + ios-sim), UniFFI
   bindings generated per-platform; SwiftPM binary target consumed by all Apple shells.
3. **Shared Swift layer:** split `shells/macos` into `shells/apple/QuasarKit` (views, theme
   from C0, media session controller, input — everything not AppKit-bound) + thin
   `shells/apple/macos` app target; `ios`/`tvos` targets are then mostly project scaffolding.
   Platform-conditional input (NSEvent vs touch vs focus engine) behind a protocol.
4. **CI matrix:** the existing matrix **already covers** `aarch64-apple-ios` (`ci.yml:60`)
   and `x86_64-unknown-linux-gnu` (`ci.yml:56`) — do not duplicate them. Net-new:
   `aarch64-apple-tvos` (+`-sim`) only — Rust **tier-3**, no prebuilt std, so it needs
   nightly + `-Zbuild-std` or falls back to an xcodebuild compile-check on the macOS runner;
   and compile the future `media-linux` feature stub **under the existing Linux job**, not a
   new one. Keep it compile-check-only (no simulators in CI yet).
5. **Linux shell decision record:** short ADR choosing egui vs Slint vs GTK for the Linux
   shell (spec leaves it open); decision only, no implementation.
6. **Distribution note:** Sparkle stays macOS-only (spec §7); handshake UX must not assume it
   (already spec'd) — verify Track C's update surfaces respect that.

**Acceptance:** tvOS compile-check green in CI **via whichever mechanism the tier-3 spike
selects** (`-Zbuild-std` cargo check or xcodebuild) — a plain stable `cargo check` is expected
to fail and is not the bar; XCFramework builds from a clean clone; macOS app builds against
QuasarKit with no behavior change (visual-inspection checklist re-run); ADR merged; a scaffold
`shells/apple/tvos` target compiles (blank screen is fine).

---

## Sequencing & dependencies

```
A (OpenAPI)  ──────────────┐  A2 spike starts now (against the monorepo yaml);
                           │  A1 mirror = EXTERNAL blocker for A3–A5
B (Smoothness) ────────────┤  independent, start now
                           │
C0 tokens → C1 library → C2 launch → C3 session   (C1 wants A's /v1/me/profiles + sessions-list;
                           │                        C1 focus system is shared with D3)
D1-2 gamepad capture ──────┤  (D3 nav rides C1's focus system; D5 blocked on amendment sign-off)
                           │
E (platform prep) — E1 overlaps spec Phase 1 leftovers; E3 should follow C0 so the theme
                    lands directly in QuasarKit rather than moving twice.
```

**Contract motions required (all additive, all sign-off-gated in `quasar-protocol`):**
1. Mirror `openapi.yaml` into `quasar-protocol` (A1 prerequisite — it's a frozen artifact).
2. App `kind`/`tags` field (C1 sectioning) — PROPOSAL.
3. Gamepad force-feedback messages (D5) — PROPOSAL, already sketched in spec §5.1.

**Out of scope (unchanged from spec):** clipboard, TURN/WAN, transparent resume,
Windows/Android shells, Mac App Store.

---

## Decisions (2026-07-14 — operator delegated the open calls; recorded here as binding for execution)

1. **OpenAPI mirror: GO.** Mirroring `openapi.yaml` into `quasar-protocol` (with the drift
   guard) is the first Track A action, executed monorepo-side by the implementing session.
2. **App `kind` field: draft the additive amendment now** in `quasar-protocol`
   (`kind: "app"|"game"|"desktop"`, default `"app"`); sign-off gate stands, client ships the
   heuristic grouping behind the same UI until it lands.
3. **Force-feedback amendment: draft now, implement only after human sign-off** (contract
   discipline per AGENTS.md — not waivable by this plan). D1–D3 (capture, report, nav)
   proceed regardless.
4. **Execution order:** B1+B2 (pacing + GPU convert) and A2 (codegen spike) start first;
   C0 tokens in parallel; then C1→C2→D1–D3; E follows C0; B3 (stall bug) as a standing
   debugging lane; A3–A5 and D5 when their gates clear.
5. **C0 type roles:** SF Pro for UI body (native rendering/licensing), Space Grotesk display,
   JetBrains Mono data — three faces max, display used with restraint.

---

## Review record (2026-07-14)

Separate-lane critic review (Opus): initial verdict **REVISE**; ~10 load-bearing claims
verified true (post_stats producer exists `control/mod.rs:244`; queue-depth-3 `fa57b8f`;
live HUD `on_latency` wired `MediaSessionController.swift:137`; CPU convert
`metal_render.rs:258`; g2g gate dormant; `cover_url` decoded-not-rendered; gamepad wire-only;
no `openapi.yaml` in the pinned submodule). All four Major findings applied above:
1. E4 CI double-count (iOS + Linux already in `ci.yml:56,60`) → rescoped to tvOS-only.
2. E1 audio-PC lift already landed (Phase 1 D3) → rescoped to the device-gated D4 remainder.
3. B1 `CVDisplayLink` is macOS-only + deprecated → switched to
   `CADisplayLink`/`CAMetalDisplayLink` (portable to iOS/tvOS, required by E3 sharing).
4. A1 marked EXTERNAL blocker; codegen spike named the unblocked entry point; C1 rail given a
   local-history interim.
Minor findings applied: typify-first tool ordering; mirror drift-guard obligation; `audio.rs`
per-platform split enumerated; tvOS tier-3 acceptance realism; `abs-capture-time` exposure
flagged as a spike; Track B scope note (video-only); queue re-tune as a separate A/B.
Open questions carried: libwebrtc 0.3.37 `abs-capture-time` exposure; whether the mirrored
spec will include the additive P9-07 stats/trace shapes.
