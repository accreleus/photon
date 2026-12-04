# Phase 10 — Product Experience and Client Hardening Plan (2026-07-15)

**Status:** ACTIVE — Wave 0 approved 15 July 2026; Wave 1 has not started.

**Purpose:** convert the approved direction in `Quasar Product UX Specification (Draft)` and the
2026-07-15 live application/code audit into a sequenced, resumable delivery plan for the Quasar
native client. This plan is implementation-specific; the product UX specification remains the
experience north star.

**Scope:** macOS reference client first, shared Rust/UniFFI architecture, control-plane contract
coordination, security hardening, delivery gates, maintainability, performance, accessibility, and
validated rollout. This is not a rewrite and does not reopen already-landed July 14 work.

**Git discipline:** one branch and PR per ticket; never commit or push directly to `main`; obtain a
separate-lane review; block merge on Critical/High findings; verify the remote branch SHA after each
push. Contract changes are made in `quasar-protocol`, not this repo, and retain the required human
sign-off gate.

---

## 1. Inputs and authority

This plan reconciles four inputs:

1. **Product north star:** `/Users/dev/Downloads/Quasar Product UX Specification (Draft).md`
   (15 July 2026). It defines the Stream Target model, unified Library, Recent/Pinned/Library
   hierarchy, poster artwork, fast launch, progressive disclosure, provider independence,
   personalisation, responsive behavior, status language, and Phase 10 design/validation intent.
2. **Current implementation baseline:** `docs/spec/plan-2026-07-14-client-next.md` plus the current
   `develop` tree. The July 14 plan is historical for work that has landed; this document supersedes
   it only for remaining product-experience and hardening work.
3. **2026-07-15 live UX inspection:** Library, Settings, target details, and add-server flows were
   inspected in the running macOS app. The app-detail sheet had a severe layout failure; Settings
   was cramped and developer-oriented; the Library underused wide windows; actions and
   accessibility semantics were inconsistent.
4. **2026-07-15 code audit:** security, code quality, maintainability, performance, CI/release, and
   dependency findings. Local fmt/clippy/tests and macOS shell typecheck passed; the audit found no
   Critical issue, but several High-priority release and transport risks.

Where an implementation choice conflicts with the product UX specification, stop and resolve the
product decision rather than silently weakening the experience. Where a desired experience needs a
wire change, stop at a contract proposal and follow the frozen-contract process.

---

## 2. Current baseline — preserve, do not rebuild

The following are already implemented and form the starting point:

- OpenAPI 3.1 model generation, pinned protocol submodule, generated Rust models, and a no-drift
  codegen job.
- Quasar design tokens, bundled Space Grotesk/JetBrains Mono fonts, dark-first presentation, and
  reduced-motion-aware animations.
- Cover-art loading with a gradient monogram fallback.
- A sectioned Library, local Continue Playing data, search, keyboard focus, a Command-K launcher,
  and initial gamepad navigation.
- One-interaction launch for remembered profiles, profile eligibility UI, and the Quasar orb launch
  loader.
- Server switcher, per-server Keychain entries, add-server flow, and per-server session restore.
- `CADisplayLink` presentation pacing pinned to the server-resolved stream rate.
- GPU YUV-to-RGB conversion with a verified CPU fallback.
- Gamepad capture, capability reporting, and out-of-session navigation.
- Rust session/signaling/input/health logic with strong unit-test coverage and a headless acceptance
  harness.
- Signed, notarized macOS packaging.

Phase 10 evolves these surfaces into a coherent product. It must not create parallel replacements
for them without a measured migration plan.

---

## 3. Binding product and engineering decisions

These decisions make the plan executable while preserving explicit gates for unresolved product
questions.

1. **Stream Target is initially a client-facing projection.** Build one native presentation model
   over the current app/session/profile/server data. Do not rename or mutate frozen wire types just
   to match product terminology.
2. **Library is the central destination.** Persistent filters are `All`, `Games`, `Apps`,
   `Desktops`, and `Favourites`; universal search applies within the active filter without creating
   separate navigation stacks.
3. **Home hierarchy is Recent, Pinned, then Library.** Replace the game-specific “Continue
   Playing” label. Recent is system managed; Pinned is user placed; Favourite is a durable curated
   collection. These remain distinct concepts.
4. **Default activation launches or resumes.** Single click, Return, controller A, and the quick
   launcher take the sensible primary action. Details and profile selection are not mandatory.
5. **Profiles move behind `Launch With…`.** Recommended profile selection remains the default;
   explicit resolution/refresh/codec/quality choices use progressive disclosure and remember user
   intent.
6. **Portrait artwork is the primary card grammar.** Cards use a stable 2:3 poster ratio and accept
   600x900 or larger sources. Legacy landscape artwork gets an intentional crop/contain strategy,
   never stretching.
7. **HTTPS/WSS is optional for self-hosted deployments.** Structurally valid HTTP/WS and HTTPS/WSS
   endpoints are supported in release builds. Prefer TLS when the operator has a trusted
   certificate; do not require self-signed certificates that add friction without establishing a
   useful trust chain. Secrets remain separated from persisted/general-purpose URLs.
8. **Personalisation is repository-backed behind an interface.** A device-local implementation may
   ship first so UX is not blocked, but storage scope and later server sync must be explicit and
   migratable. Do not scatter new UserDefaults helpers through views.
9. **Generated contract models remain the source of wire truth.** The Swift shell must stop growing
   a parallel hand-written API surface; Phase 10 creates a deliberate convergence path.
10. **Accessibility is a release requirement.** Hover is enhancement only; pointer, keyboard,
    controller, VoiceOver, reduced motion, increased contrast, and larger text must expose
    equivalent actions.

---

## 4. Open product decisions and contract gates

### 4.1 Decisions required before implementation locks

Resolve these in P10-01/P10-02 and record the outcome in a short Phase 10 decision document:

- Pinned presentation: compact shelf versus dock-like strip. Recommendation: a compact shelf that
  preserves standard focus/navigation behavior and works on macOS and tvOS.
- Personalisation ownership: per user, server account, client device, or a layered combination.
  Recommendation: user+server is canonical; device-local cache provides offline/early support.
- Resume definition: distinguish a live resumable session from relaunching the same target. Never
  label a destructive relaunch as transparent resume.
- Duplicate targets: stable identity and merge/disambiguation rules when two providers expose the
  same content.
- Initial sorting: recommendation is `Recently used` and `A-Z`; defer custom ordering except Pinned.
- Target status reliability and staleness window.
- Whether Hide is device-local or account-synchronised in the first release.

### 4.2 Contract work — proposal only until approved

The current API does not provide every Stream Target or personalisation field. Draft additive
proposals in `quasar-protocol` for review; never edit the submodule in place here.

Candidate additions:

- Stable target `kind` (`game|app|desktop`) and provider metadata.
- Portrait artwork variants or aspect metadata rather than overloading the existing cover URL.
- Target availability/status with freshness semantics.
- Server-backed Recent/Favourite/Pinned/Hidden state and mutation endpoints.
- Stable deduplication/provider identity if multi-provider discovery can create duplicates.
- Resumable-session capability and a safe signaling-token refresh flow, if true resume is approved.

Every proposal must include backward-compatible defaults, ownership/sync semantics, payload-size
impact, migration behavior, and tests in the protocol/control-plane repositories. Client work must
degrade cleanly when fields or endpoints are absent.

---

## 5. Delivery workstreams

Each `P10-XX` unit is intended to be a separate issue/branch/PR unless a later planning pass splits
it further. Effort labels are relative: **S** <= 2 focused days, **M** 3-5 days, **L** > 1 week or
cross-repo work.

### P10-01 — Approve terminology and Phase 10 decisions

**Effort:** S · **Depends on:** none · **Changes:** docs only

1. Promote the UX draft into the repository as the approved product UX specification, retaining
   its separation from implementation details.
2. Resolve the open decisions in section 4.1.
3. Define precise terms for Stream Target, Recent, Pinned, Favourite, Hidden, Launch, Resume, and
   Provider.
4. State initial release scope versus future concepts such as user collections and artwork edits.

**Acceptance:** approved specification and decision record; no ambiguous use of “app,” “game,”
“target,” “continue,” or “resume” remains in Phase 10 tickets.

### P10-02 — Information architecture, flows, and responsive wireframes

**Effort:** M · **Depends on:** P10-01 · **Changes:** design/docs

Produce reviewed flows and low-fidelity wireframes for:

- Library: All/Games/Apps/Desktops/Favourites, Recent, Pinned, search, sorting, and large libraries.
- Card actions: Launch/Resume, Launch With, pin, favourite, details, hide, and conditional remove.
- Target details and advanced profile selection.
- Server management for structurally valid HTTP/HTTPS self-hosted endpoints.
- Session launch, queued/starting/running/reconnecting/failover/terminal states.
- Empty, loading, offline, unavailable, stale-status, slow-server, and error states.
- Compact, standard, large, and ultrawide window widths.

Wireframes must show pointer, keyboard focus, controller focus, and VoiceOver action ordering—not
only static pointer screenshots.

**Acceptance:** hierarchy and interaction are approved before high-fidelity component work; every
primary and failure flow has an owner and exit path.

### P10-03 — Secure transport and secret lifecycle

**Effort:** M · **Depends on:** P10-01 policy decision · **Changes:** macOS shell, Rust media,
packaging

1. Document why ATS permits self-hosted HTTP endpoints, while keeping application-level scheme and
   origin validation mandatory.
2. Validate server URLs structurally; accept HTTP and HTTPS. Do not rely on string-prefix checks.
3. Accept WS and WSS signaling endpoints, reject non-WebSocket schemes, and reject HTTPS-to-HTTP
   redirect downgrades.
4. Set explicit request/resource timeouts and a redirect policy that rejects secure-to-insecure
   downgrades; surface timeout and certificate failures distinctly from authentication failures.
5. Treat HTTP/WS as a supported self-hosted transport rather than a developer-only exception.
6. Pass signaling endpoint and token separately across Swift/UniFFI/Rust so secrets are not retained
   in a general-purpose URL string. Redact secrets from all logs/errors.
7. Review stored-password behavior. Prefer refresh tokens when the server supports them; otherwise
   make password retention explicit and removable while preserving Keychain-only storage.
8. Test removal of `com.apple.security.cs.disable-library-validation` with the co-signed bundled
   dylib. Keep it only if a reproducible signed-release constraint proves it necessary and record
   that evidence.

**Acceptance:** release builds support structurally valid HTTP/HTTPS and WS/WSS endpoints; redirects
cannot silently downgrade HTTPS or cross origin; no token appears in logs, UserDefaults, crash text,
or persisted/general-purpose URLs; signed app launches and streams with the minimum entitlement set.

### P10-04 — CI, release integrity, and dependency security

**Effort:** M · **Depends on:** none

1. Restore automatic cheap PR checks: fmt, clippy, Rust tests, protocol-pin, OpenAPI drift,
   `scripts/check/typecheck-macos-shell.sh`, and the gamepad mapper self-test.
2. Keep expensive cross-platform checks manual or path-filtered if runner cost requires it; cost is
   not a reason to omit the core PR gate.
3. Require the release workflow to prove the tag commit is reachable from `main` and that the exact
   SHA passed required CI before signing/publishing.
4. Pin third-party Actions by immutable commit SHA and pin codegen tool versions.
5. Add RustSec/OSV dependency scanning and a reviewed allowlist for informational/unmaintained
   advisories.
6. Upgrade `anyhow` from 1.0.102 to >=1.0.103 (RUSTSEC-2026-0190) and verify the lockfile.
7. Correct stale CI comments that still describe libwebrtc as absent.

**Acceptance:** every PR receives automatic core validation; a tag from an unvalidated or non-main
commit cannot publish; dependency advisories are visible and policy-controlled.

### P10-05 — Stream Target presentation model and repository seams

**Effort:** L · **Depends on:** P10-01; contract proposals may run in parallel

Create a client-facing `StreamTarget` projection with stable semantics for:

- identity, title, type, provider, artwork, server, status, capabilities, recommended profile;
- recent/pinned/favourite/hidden flags and recency metadata;
- primary action (`launch|resume|unavailable`) and concise unavailability reason;
- duplicate disambiguation and deterministic ordering.

Create protocols/repositories for:

- target catalogue;
- personalisation;
- recent/session history;
- profile recommendation;
- artwork loading/cache;
- server status.

The SwiftUI layer consumes these projections instead of decoding persistence or querying Keychain
from `body`. Current `LibraryApp` remains at the HTTP boundary.

**Acceptance:** views can render representative targets without knowing raw API models,
UserDefaults keys, or Keychain queries; absent new server fields use explicit fallbacks; unit tests
cover mapping, duplicate IDs, missing artwork, stale status, and all target types.

### P10-06 — Control-plane and application-state convergence

**Effort:** L · **Depends on:** P10-05 can overlap

1. Stop expanding the hand-written Swift `ControlModels`/`ControlClient` mirror.
2. Choose and document one convergence path:
   - preferred: expose the generated Rust control client through an async UniFFI facade while Swift
     retains platform URLSession/TLS policy behind a transport adapter; or
   - generate Swift models/client metadata from the same pinned OpenAPI spec if the transport seam
     cannot cross UniFFI cleanly.
3. Split `AppState` into focused coordinators/stores: authentication, servers, catalogue,
   personalisation, launch, and active session.
4. Give every async operation an owned cancellable task or request generation. Server switch,
   logout, and route changes cancel or invalidate stale work.
5. Replace the single global `isBusy` flag with operation-specific states.
6. Preserve typed errors through the coordinator boundary and expose actionable retry/degraded
   states to views; do not swallow optional-feature failures without diagnostics.

**Acceptance:** one wire-model source of truth; stale requests cannot repopulate a switched or
logged-out view; concurrent refresh/launch/probe tasks have independent state; coordinators are
unit-testable without SwiftUI.

### P10-07 — Responsive Library shell and navigation

**Effort:** L · **Depends on:** P10-02, P10-05

1. Implement persistent All/Games/Apps/Desktops/Favourites filters with a clear active state.
2. Rename and rebuild Continue Playing as Recent with useful recency/status/profile context.
3. Add Pinned as the approved shelf treatment.
4. Keep universal search and sorting attached to the same catalogue; keep the active filter visible
   during long scrolls.
5. Replace the unconstrained flexible grid with adaptive min/max poster widths, stable 2:3 ratios,
   fluid gaps, intentional maximum content widths where appropriate, and consistent partial rows.
6. On ultrawide layouts, add useful columns/hierarchy rather than dead space; on compact layouts,
   reduce columns without a horizontally scrolling primary grid.
7. Preserve Command-K, arrow-key, and controller navigation using one deterministic focus order.
8. Move UserDefaults/Keychain reads out of SwiftUI body evaluation.

**Acceptance:** reviewed screenshots and interaction recordings at the validation sizes in section
7; no unexplained dead region; focus remains visible and predictable after filtering/searching;
large-library scrolling and search meet performance budgets.

### P10-08 — Poster card, artwork, and accessibility system

**Effort:** M · **Depends on:** P10-02, P10-05, can overlap P10-07

1. Introduce the final 2:3 poster component with crop/contain rules and an artwork focal-safe area.
2. Upgrade generated fallbacks so repeated missing artwork remains distinguishable—use deterministic
   palette/texture/iconography derived from target identity/type rather than identical gradients.
3. At rest show artwork, title, concise type/provider context when useful, and a non-colour-only
   status.
4. Hover/focus reveals Launch or Resume and overflow without layout shift. No action is hover-only.
5. Replace gesture-only cards with semantic buttons/accessibility actions. Define a single default
   activation and a separate Details/overflow path; remove conflicting single/double-tap behavior.
6. Give all icon-only controls explicit labels, help, keyboard shortcuts where appropriate, and
   minimum hit targets.
7. Respect Reduce Motion, Increase Contrast, VoiceOver, Full Keyboard Access, and larger text.

**Acceptance:** VoiceOver announces title, type, status, primary action, and available secondary
actions in a stable order; keyboard/controller/pointer produce the same primary result; colour and
motion are never the sole signal.

### P10-09 — Personalisation and migration

**Effort:** L · **Depends on:** P10-01 ownership decision, P10-05; server sync contract optional

1. Implement Favourite, Pinned, Recent, and Hidden through the personalisation repository.
2. Define optimistic UI and rollback behavior for future server-synchronised mutations.
3. Migrate existing local Continue Playing and last-profile state without data loss.
4. Scope all persisted records by the approved user/server/device key; eliminate global app-ID
   collision behavior.
5. Cap and prune local caches; define logout, remove-server, and account-switch behavior.
6. Instrument migration failures locally without recording target titles or credentials.

**Acceptance:** state survives restart, remains isolated between servers/users, migrates existing
history once, and has deterministic conflict/failure behavior; the UI clearly distinguishes
Recent/Favourite/Pinned.

### P10-10 — Fast launch, Target Details, and `Launch With…`

**Effort:** M · **Depends on:** P10-02, P10-05, P10-06

1. Make primary card activation and quick-launch results launch/resume with the recommended or
   remembered valid profile—never open mandatory configuration.
2. Move advanced profiles to `Launch With…` in overflow/context/details.
3. Redesign Target Details as a responsive, scrollable surface rather than a fixed-width sheet.
   Separate artwork/metadata from advanced choices and keep the primary action visible.
4. Replace eligibility jargon with user-facing guidance; retain raw diagnostics behind an advanced
   disclosure.
5. Do not dismiss the launch surface until the request has been accepted, or transition it into the
   launch/FSM state so failures stay attached to the initiating action.
6. Revalidate remembered profiles when server/client capabilities change.

**Acceptance:** normal launch requires one activation; profile selection is optional; detail layout
works at minimum window height and with long descriptions/reason lists; admission/transport errors
remain actionable and contextual.

### P10-11 — Server, Settings, and session-surface polish

**Effort:** M · **Depends on:** P10-02, P10-03, P10-06

1. Separate user settings from developer diagnostics. Move H.264 override and input trace controls
   into an Advanced/Developer section with plain-language consequences.
2. Make Settings and server sheets responsive/scrollable; remove truncation and fixed layouts that
   fail with larger text.
3. Show server security, reachability, sign-in, and stale/offline state without exposing raw
   infrastructure as the primary Library hierarchy.
4. Standardise status vocabulary across target cards, launch loader, server rail, and session
   overlays; include icon/text, not colour alone.
5. Fix destructive keyboard behavior: Escape releases/dismisses; it must not end a session. Give
   End Session a distinct shortcut or confirmation according to the wireframe decision.
6. Ensure reconnect/failover retains the last frame with non-blocking feedback; terminal failures
   expose retry/relaunch/back-to-library actions consistently.
7. Restyle HUD and advanced diagnostics without allowing them to dominate the default session.

**Acceptance:** ordinary Settings contains no protocol filenames, environment variables, or codec
implementation jargon; all sheets survive compact height and accessibility text; every session
state has a tested entry and exit path.

### P10-12 — Library and artwork performance

**Effort:** M · **Depends on:** P10-05/P10-07 component seams

1. Add an explicit artwork loader/cache with request coalescing, cancellation, memory/disk limits,
   image downsampling, and placeholder/error states. Do not rely on unbounded `AsyncImage` behavior.
2. Cache catalogue grouping, filters, persisted overrides, and profile lookups; do not repeatedly
   decode UserDefaults during render.
3. Debounce/cancel search work and run large-catalogue filtering outside expensive body evaluation.
4. Add fixture-driven performance tests for 100, 1,000, and 5,000 targets with missing/slow/broken
   artwork.
5. Record launch-to-feedback and search-to-results timings using privacy-safe local metrics.

**Acceptance budgets:**

- Search/filter result update p95 <= 100 ms for 5,000 local targets on the reference Mac.
- No main-thread network, Keychain, JSON decode, or image decode in steady-state scrolling.
- Sustained 60 fps Library scrolling on the reference Mac with 1,000 targets after cache warmup.
- Artwork cache has documented limits and releases off-screen pressure.

### P10-13 — Media copy-path and long-session performance

**Effort:** L/spike · **Depends on:** none; run separately from UI work

1. Measure current per-frame `to_i420` conversion, tight-pack allocation/copy, texture upload, GPU
   conversion, and present submission independently at 1080p60, 1440p120, and 4K120.
2. Spike native `CVPixelBuffer` exposure from `libwebrtc` 0.3.37. Preferred end state:
   `CVPixelBuffer` -> `CVMetalTextureCache` -> shader -> drawable with no CPU plane repack.
3. If the binding cannot expose native buffers, reuse plane storage, preserve stride where Metal can
   consume it, and remove per-frame `Vec` allocations before considering a binding fork.
4. Preserve the CPU fallback and verified BT.709 color reference.
5. Re-run the present queue A/B only after host delivery-burst behavior is stable; do not combine
   queue-depth and copy-path changes in one experiment.
6. Execute >=30-minute soaks on aux-infra and lab-host, including fullscreen/display transitions, input,
   audio, and stop/relaunch. Always stop sessions started for tests.

**Acceptance:** measured reduction in present CPU p95 and allocation rate; no colour regression;
present drop <=1%; zero unexplained freezes in both rig soaks; no g2g/cadence regression against the
current release baseline. If zero-copy is blocked, publish the binding limitation and best measured
fallback rather than claiming completion.

### P10-14 — Validation, rollout, and completion report

**Effort:** L · **Depends on:** all release-scoped tickets

1. Run the full verification matrix in section 7.
2. Perform a separate-lane UX/accessibility review against the approved specification, not against
   the old screen layout.
3. Validate migration with real pre-Phase-10 preferences/Keychain data and rollback-safe fixtures.
4. Dogfood the signed release candidate against aux-infra and lab-host; capture evidence for launch,
   profiles, input, audio, long-session stability, and teardown.
5. Produce a browser-openable HTML completion report with before/after screenshots, ticket/PR map,
   known limitations, performance/security results, and deferred contract work.
6. Roll out behind a pre-release channel if personalisation or catalogue contracts are not yet
   proven at production scale.

**Acceptance:** all Phase 10 release gates are evidenced; no Critical/High review or security
finding remains open; rollback/migration path is documented; deferred work is explicit and does not
masquerade as shipped behavior.

---

## 6. Sequencing and dependency graph

Recommended execution waves:

```text
Wave 0 — Decisions and design
  P10-01 terminology/decisions -> P10-02 IA/flows/wireframes
             |                         |
             +------ contract proposals (external, sign-off gated)

Wave 1 — Safety and foundations (parallel)
  P10-03 secure transport
  P10-04 CI/release/dependencies
  P10-05 Stream Target + repository seams
  P10-13 media copy-path spike

Wave 2 — Architecture
  P10-06 control/state convergence
  P10-09 personalisation storage/migration starts after P10-05 decisions

Wave 3 — Product surfaces
  P10-07 responsive Library ----+
  P10-08 cards/accessibility ----+--> P10-10 launch/details
  P10-09 personalisation --------+--> P10-11 settings/server/session polish
  P10-12 Library performance follows stable P10-07 component boundaries

Wave 4 — Validation and rollout
  P10-14 signed candidate, both rigs, accessibility, migration, completion report
```

Do not put all Phase 10 work on one long-lived branch. Land foundations incrementally and keep
`develop` usable after each PR. P10-03 and P10-04 are early because later polish should not ship on
development-grade transport/release safeguards. P10-13 stays isolated so media performance changes
do not destabilise UI delivery or blur benchmark attribution.

### 6.1 Execution limits — how to avoid unbounded work

The wave gates below are the contract. Once every required exit condition passes, the wave is done.
More findings, more screenshots, or more refactoring are not success criteria.

- **Review the change, not the universe.** PR reviews cover changed code and directly affected
  boundaries. A repo-wide audit happens once, in Wave 4, and only against this plan's release gates.
- **Investigations need a question.** Before research or instrumentation, write the specific claim
  being tested and the evidence that will answer it. Do not perform open-ended “look for anything”
  exploration.
- **Use a 90-minute initial stop-loss.** If an unexpected issue is not explained after one focused
  reproduction and one evidence pass, choose one: fix it if it blocks the current exit gate, create
  a bounded follow-up ticket, or escalate the blocker. Do not silently turn it into a new workstream.
- **Severity controls scope.** Newly found Critical/High issues affecting the current release gate
  may expand the wave. Medium/Low issues outside the changed surface are recorded and deferred.
- **No speculative platform work.** Portability is a design constraint, not permission to implement
  iOS/tvOS/Linux/Windows shells during Phase 10.
- **No unnecessary live-rig work.** Use aux-infra/lab-host only for transport, launch, session, input,
  audio, or media changes—and for the bounded Wave 4 release checks. Library-only PRs use fixtures.
- **Spikes end in decisions.** A spike is complete when it produces measured evidence and a
  go/fallback/no-go decision. It does not need to implement the chosen production path.
- **One evidence bundle per wave.** Required evidence is limited to the listed commands, focused
  tests, named screenshots/recordings, and decision notes. Do not repeat already-passing evidence
  without a relevant code change.

### 6.2 Hard done gates by wave

#### Wave 0 — Decisions and design: DONE gate

**Gate status:** PASSED — product/operator approved P10-01 and P10-02 on 15 July 2026.

**Entry:** the Product UX specification and this implementation plan are available.

**Required exit conditions:**

1. P10-01 records decisions for Pinned presentation, personalisation ownership, Resume semantics,
   duplicate targets, initial sorting, status freshness, and Hidden scope.
2. A one-page `Must ship / Deferred` list fixes Phase 10 release scope.
3. P10-02 supplies approved wireframes for Library, Target Details, Launch With, Settings/server,
   and session/error states at compact, standard, and ultrawide sizes.
4. Pointer, keyboard, controller, and VoiceOver primary actions are annotated on those flows.
5. Every desired field/endpoint is classified as: available now, client fallback, or protocol
   proposal. Proposal ownership is named; approval is not required to finish Wave 0.

**Evidence:** decision document, scope list, wireframe links, and contract-gap table.

**Not required:** application code, high-fidelity mockups, protocol implementation, or live-rig
testing. When the five conditions above are approved, stop Wave 0.

#### Wave 1 — Safety and foundations: DONE gate

**Entry:** Wave 0 scope and transport/personalisation decisions are approved.

**Required exit conditions:**

1. P10-03 supports the approved self-hosted HTTP/HTTPS and WS/WSS policy, structurally validates
   endpoints, separates signaling token from URL, and proves log redaction. Request timeout,
   same-origin redirects, and HTTPS downgrade behavior have focused tests.
2. P10-04 runs the cheap Rust+Swift checks automatically on PRs; releases reject a tag whose exact
   SHA is not validated and reachable from `main`; third-party build actions/tools are pinned.
3. `anyhow` is patched beyond RUSTSEC-2026-0190 and the automated advisory scan passes or has an
   explicitly reviewed allowlist entry.
4. P10-05 lands the `StreamTarget` projection and repository protocols with mapping tests for all
   target types, missing fields, duplicate IDs, and stale/unavailable state. No production UI
   redesign is required yet.
5. P10-13 publishes baseline copy/allocation/present measurements plus exactly one decision:
   pursue zero-copy, implement reusable-buffer fallback, or no-go with a documented binding block.
6. The local gates in section 7.1 pass for the merged Wave 1 tree.

**Evidence:** CI run links, security-focused tests, advisory result, StreamTarget unit tests, and one
media spike note/benchmark table.

**Not required:** completed personalisation, redesigned Library, zero-copy implementation, or soak
tests. The media spike decision—not the optimisation—is the Wave 1 gate.

#### Wave 2 — Architecture: DONE gate

**Entry:** StreamTarget/repository seams exist and Wave 1 safety gates pass.

**Required exit conditions:**

1. P10-06 implements the selected single-spec control-model path; no new hand-written Swift wire
   model is introduced, and the old mirror is removed or has a named, bounded deletion ticket.
2. Authentication, servers, catalogue, personalisation, launch, and active-session work have named
   owners/coordinators. `AppState` is no longer the implementation home for all six concerns.
3. Logout, server switch, overlapping refresh, failed probe, and launch cancellation have focused
   tests proving stale tasks cannot mutate current state.
4. The global `isBusy` behavior is replaced by operation-specific state on the migrated flows.
5. P10-09's repository persists and isolates Recent/Pinned/Favourite/Hidden according to the Wave 0
   decision, with one-time migration tests for existing Continue Playing and last-profile data.
6. The local gates in section 7.1 pass.

**Evidence:** architecture decision, coordinator/repository tests, concurrency tests, migration
fixtures, and local-gate output.

**Not required:** final visual styling or server-side personalisation sync when the protocol is not
approved. A tested local repository behind the final interface satisfies the Wave 2 gate.

#### Wave 3 — Product surfaces: DONE gate

**Entry:** Wave 2 state/repository paths are stable and approved wireframes exist.

**Required exit conditions:**

1. All/Games/Apps/Desktops/Favourites, Recent, Pinned, universal search, and approved sorting operate
   over one catalogue and retain deterministic focus.
2. Normal pointer/Return/controller-A/Command-K activation launches or resumes in one action;
   advanced profiles are available through Launch With.
3. Poster cards and Target Details meet the approved responsive behavior at 720x480, 1024x768,
   1440x900, and 2560x1080. No primary content is clipped and no unexplained wide dead area remains.
4. The focused accessibility pass succeeds: semantic card actions, labelled icon buttons,
   colour-independent status, Reduce Motion, Increase Contrast, larger text, keyboard-only flow,
   VoiceOver primary flow, and controller-only Library-to-launch flow.
5. Settings contains no protocol filenames/environment-variable jargon in its default surface;
   Escape never ends a session; launch errors remain attached to the initiating flow.
6. P10-12 budgets pass: search/filter p95 <=100 ms for 5,000 fixture targets, no steady-state
   main-thread Keychain/JSON/image decode/network work, and 60 fps warm-cache scrolling on the
   reference Mac with 1,000 targets.
7. One macOS smoke session proves Library -> launch -> first frame -> input -> end session. A long
   soak and exhaustive profile matrix are not required here.
8. The local gates in section 7.1 pass.

**Evidence:** the four named viewport captures, one pointer/keyboard/controller recording or
checklist, VoiceOver checklist, performance report, smoke-session result, and local-gate output.

**Not required:** every permutation of viewport, target count, rig, and profile. Use the broader
section 7 matrix only where a changed component or failure mode makes it relevant.

#### Wave 4 — Validation and rollout: DONE gate

**Entry:** Waves 0-3 are complete and a signed release candidate exists.

**Required exit conditions:**

1. Run one bounded repo-wide release audit against section 8 only. All Critical/High findings are
   fixed or explicitly accepted by the operator; Medium/Low findings do not block release.
2. The signed/notarized candidate passes the section 7.5 transport, secret, entitlement, dependency,
   and release-provenance checks.
3. Migration passes once from a representative pre-Phase-10 data fixture and rollback behavior is
   documented. Do not exhaustively enumerate synthetic historical states.
4. Accessibility validation covers one complete VoiceOver flow, one keyboard-only flow, and one
   controller-only Library -> launch -> play -> quit flow.
5. Live validation is bounded to:
   - a 1080p60 smoke session on each rig; and
   - one >=30-minute representative high-profile soak on each rig when Wave 1/P10-13 resulted in a
     media-path change. If no media path changed, retain the last passing soak evidence and run only
     the smoke sessions.
6. Every live session started by validation is stopped and the remote/local SHA is recorded.
7. P10-14 publishes the completion report with before/after evidence, gate results, known
   limitations, deferred tickets, and rollback instructions.

**Evidence:** release-audit checklist, signed-artifact verification, migration result, three input
flow checklists, bounded rig results, and completion-report link.

**Stop condition:** when these seven conditions pass, Phase 10 is done. Do not extend the release
cycle to chase optional polish, additional metrics, or unrelated Medium/Low findings.

---

## 7. Verification matrix

This section is the available test catalogue, not a command to run every permutation after every
change. The Wave gates in section 6.2 name the mandatory subset; add another case only when the
changed surface or a reproduced failure makes it relevant.

### 7.1 Local gates on every implementation PR

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
bash scripts/check/typecheck-macos-shell.sh
swift run --package-path shells/macos GamepadMapperSelfTest
```

Also run protocol-pin/OpenAPI no-drift checks when contract/generated files are involved. Add focused
Swift tests or self-test executables for new pure Swift domain/repository logic; typecheck alone is
not behavioral verification.

### 7.2 Responsive visual matrix

Test at minimum:

| Class | Window/content target | Required coverage |
|---|---:|---|
| Compact | 720x480 | minimum supported layout, sheets, large text |
| Standard | 1024x768 | primary laptop window |
| Large | 1440x900 | wide Library hierarchy and grids |
| Desktop | 1728x1117 or equivalent | high-density large display |
| Ultrawide | 2560x1080 | useful columns/spacing, no dead expanse |

For each size capture: empty, loading, populated, long-title, missing-art, offline, search-no-match,
details, Launch With, settings, and at least one session failure state.

### 7.3 Input and accessibility matrix

- Pointer: hover, single primary activation, overflow/context actions, scrolling.
- Keyboard: Tab/Shift-Tab, arrows, Return, Escape, Command-K, menu commands.
- Controller: D-pad/stick focus, A primary action, B back, menu/local overlay, play/quit loop.
- VoiceOver: landmarks, filter state, card label/value/actions, dynamic status announcements,
  destructive-action confirmation.
- Reduce Motion, Increase Contrast, larger text, and colour-independent states.

### 7.4 Catalogue/data matrix

- 0, 1, 20, 100, 1,000, and 5,000 targets.
- All three target types; duplicate titles across servers/providers.
- Missing, corrupt, slow, landscape, portrait, and high-resolution artwork.
- Offline/stale servers, unavailable targets, slow API, auth expiry, rate limiting, and partial
  optional-endpoint support.
- Migration from existing Continue Playing, last-profile, server list, and Keychain entries.

### 7.5 Security/release matrix

- HTTP/WS and HTTPS/WSS success; invalid certificate, hostname mismatch, redirect downgrade, and
  cross-origin redirect rejection.
- Token/log/crash scan and UserDefaults inspection.
- Codesign/notarization/staple verification with minimum entitlements.
- Release refusal for tag not on validated `main` SHA.
- RustSec/OSV scan with reviewed disposition.

### 7.6 Live media matrix

- aux-infra AMD VA: `http://192.0.2.8:8080`.
- lab-host RTX 5090: `http://192.0.2.4:18080`.
- 1080p60, 1440p120, and highest safely supported profile.
- Windowed/fullscreen/display move; keyboard/mouse/controller; audio; HUD; reconnect/failure where
  safely inducible; >=30-minute soak.
- Use the native latency instrument/harness, cross-check with qses observability, and stop every
  session started for validation.

---

## 8. Release definition of done

Phase 10 is complete only when all of the following are true:

### Product experience

- Library presents unified Stream Targets with All/Games/Apps/Desktops/Favourites filters.
- Recent, Pinned, Favourite, and Hidden have distinct, persistent, documented semantics.
- Normal launch/resume is one activation; `Launch With…` contains advanced profile choices.
- Poster grid and details are intentionally responsive from compact to ultrawide.
- Status and failure language is consistent, useful, and not colour-only.
- Provider/server detail supports decisions without becoming the everyday organising principle.

### Security and delivery

- HTTPS/WSS is preferred when backed by an operator-trusted certificate, but HTTP/WS remains a
  supported self-hosted deployment mode; secrets are not embedded in persisted/general-purpose URLs or
  logs.
- Minimum hardened-runtime entitlements are documented and verified.
- Automatic PR gates cover Rust and the macOS shell.
- Published releases are built only from a validated `main` SHA with pinned build actions/tools.
- No unreviewed dependency advisory remains.

### Quality and maintainability

- Views consume a Stream Target/repository layer rather than persistence, Keychain, and raw API
  models.
- Wire models have one generated source of truth or a documented single-spec generation path.
- Async operations are cancellable/generation-safe and expose operation-specific state.
- New Swift domain/repository behavior has executable tests.

### Performance and validation

- Library meets the search/scroll budgets in P10-12.
- Media copy-path outcome is measured and both rigs pass long-session gates.
- Accessibility/input matrix passes, including a controller-only library-to-session loop.
- Migration and rollback are tested.
- The completion report records before/after evidence, limitations, and all deferred contract work.

---

## 9. Explicitly deferred / out of scope

- Implementing unsigned contract proposals before protocol approval.
- A provider-management/admin console in the primary Library.
- Transparent resume without server-supported signaling-token renewal.
- Custom user collections, smart collections, and artwork editing unless Phase 10 decisions promote
  them.
- Full iOS/tvOS/Windows/Android/Linux product shells; Phase 10 components must remain portable, but
  macOS is the delivery target.
- TURN/WAN architecture beyond enforcing safe transport behavior on the client.
- Mac App Store packaging and Sparkle unless separately promoted into release scope.

These deferrals must not create misleading UI. Unsupported capabilities are absent or explicitly
labelled—not represented by nonfunctional controls.
