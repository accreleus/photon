# Phase 3 — autonomous execution decisions log (shell FSM-UX)

> **SUPERSEDED** — predates the native client architecture reset (2026-09-02). See [native-client-architecture-reset.md](native-client-architecture-reset.md) for the current architecture and plan.

Branch: `docs/native-client-spec-kickoff`. Phase 3 per `native-client-spec.md` §8 is mostly SwiftUI
(state-specific screens, server switcher, resume) — **not buildable/verifiable in this environment**
(no Xcode/visual harness). Doing the **Swift-independent** pieces here; the UI itself is left for a
session that can drive + see the app.

## D9 — evdev keycode table (`core/src/keymap.rs`) + FFI
**The hard blocker for real keyboard input** (spec §2.3/§5): no `NSEvent.keyCode → evdev` table
existed anywhere. `input.md` nominally puts it "in the shell", but the tested core is the better
home — one source of truth, portable, and unit-testable — so the shell key handler is a thin call.
**Decision:** `evdev_from_macos_keycode(u16) -> Option<u32>` mapping macOS virtual keycodes (`kVK_*`,
Carbon `HIToolbox/Events.h`) to Linux evdev (`KEY_*`, `input-event-codes.h`). Positional/physical
mapping (layout applied host-side by the compositor, same as the browser). Full coverage: letters,
digits, symbols, whitespace/editing, L/R-distinguished modifiers, arrows + nav cluster, F1–F20, both
keypads, ISO §-key. Unmapped keys (`fn`, media/brightness, JIS-only) return `None` → shell drops
them, never a fabricated code. `NumLock`(Clear)/`Insert`(Help) use the conventional PC equivalents.
**Correctness guard:** a test sweeps the entire u16 keycode space and asserts the mapping is
**injective** (no two physical keys collide onto one evdev code) and covers ≥110 keys — this catches
any transcription error in the table, not just the spot-checked keys.
**FFI + bindings:** `evdev_from_macos_keycode` exported over UniFFI; Swift bindings regenerated
(`swiftc -typecheck` passed). +8 core tests, +1 FFI bridge test.

## Not done here (shell-gated — needs the app build + visual verification)
- State-specific screens for the 11 FSM states (reconnect backoff, failover progress, retry on
  retryable admission codes) — SwiftUI.
- Reconcile launch-time vs mid-session no-host/quota into one state-keyed presentation — SwiftUI.
- Per-screen error/empty/loading states; multi-control-plane server switcher; resume entry point —
  all SwiftUI + Keychain, and the server switcher needs live endpoints to verify.

**Why not model UI state in core:** the shell owns view state (SwiftUI `@State`); adding core enums
with no consumer would be speculative and unverifiable. The core now provides every non-UI primitive
the shell binds to (session FSM via `session_next`, health via `classify_health`, keymap via
`evdev_from_macos_keycode`). The remaining Phase 3 work is genuinely presentation and belongs in a
shell-driving session.

## Phase 3 status summary
| Item (spec §3) | State | Evidence |
|---|---|---|
| evdev keycode table + FFI (keyboard-input blocker) | ✅ done, injective, +9 tests | D9 |
| State-specific FSM screens | ✅ overlays split (D11); live-visual open | SwiftUI |
| Reconcile no-host/quota code paths | ✅ done (D12); live verification open | SwiftUI |
| Per-screen error/empty/loading | ⏸ shell-gated | SwiftUI |
| Multi-control-plane server switcher | ✅ done (D13); live two-endpoint verification open | SwiftUI + Keychain |
| Resume entry point | ⏸ shell-gated | SwiftUI |

---

## Session 2 (back at the laptop — swiftc + xcodebuild now available)

Verification ceiling is `scripts/check/typecheck-macos-shell.sh` (`swiftc -typecheck` of every shell
source against the generated bindings). A standalone `swift build` is **not** wired to link the
Rust staticlib (Package.swift links only system frameworks; the packaging script places the dylib
manually), so a full link fails on undefined `uniffi_*` symbols — an env/packaging gap, not a code
issue. The typecheck script's own header documents this as the intended ceiling. Visual FSM/state
verification still needs a running app + a live host.

## D10 — Shell keyboard mapping routed through the core evdev table
**File:** `shells/macos/Sources/QuasarClient/Media/InputCapture.swift`
**Decision:** deleted the hand-maintained partial Swift evdev table (~60 keys — no F-keys, keypad,
punctuation, or nav cluster) and replaced both keyDown/keyUp lookups with the core FFI
`evdevFromMacosKeycode(keycode:)` (D9). One source of truth; the shell now covers the full tested
~110-key table for free. The Escape-in-capture check keeps its literal `keyCode == 53` (a capture
control, not a wire mapping). `swiftc -typecheck` PASSED.

## D11 — State-specific FSM overlays (P9-06 / spec §3)
**File:** `shells/macos/Sources/QuasarClient/Views/PlayView.swift`
**Decision:** split the single generic centered card into two intent-specific overlays:
- **`TransientBanner`** (new, top-anchored, non-blocking, with spinner) for `reconnecting` /
  `failover` — the last decoded frame stays **visible** behind a slim banner instead of being hidden
  by a black card (a frozen frame reads better than a blank screen during a blip). Failover stays
  dead-end-free (no return button — resolves to running or terminal).
- **`StatusOverlay`** (blocking card) keeps the pre-frame progress + terminal/admission states, now
  with a **progress spinner** on in-progress states (starting/queued/waiting-first-frame) and
  relaunch-oriented copy on noHost/quota.
Addresses spec §3's "non-blocking reconnect banner over the last frame" and "failover progress, no
dead-end." `swiftc -typecheck` PASSED. Visual verification of each state is host-gated.

**Not done (deliberately deferred — want a running app / live endpoints):**
- Reconcile launch-time (`AppDetailView` errorMessage) vs mid-session (`PlayView` FSM) no-host/quota
  into one presentation — a moderate `AppState` refactor better validated by driving both paths live.
  → **Done in D12 (session 3); live verification still open.**
- Multi-control-plane **server switcher** — a substantial feature (server list, per-server Keychain,
  onboarding) that genuinely needs live endpoints to verify, not typecheck-blind construction.
- Resume entry point.

---

## Session 3

## D12 — Launch-time vs mid-session no-host/quota reconciled to one state-keyed presentation
**Files:** `Views/SessionOverlays.swift` (new), `ViewModels/AppState.swift`, `Views/PlayView.swift`,
`Views/LibraryView.swift`
**Bug found while grounding:** the launch-time path was not just divergent — it was **invisible**.
`AppDetailView`'s Launch button calls `appState.launch(...)` then `dismiss()` *synchronously*
(`AppDetailView.swift:59-60`), so the sheet closes before the async launch result arrives; the
admission `errorMessage` it would have rendered (`:52-54`) had no surface (LibraryView never showed
`errorMessage`). Spec §3.1's "launch error banner ◑" overstates the pre-change state.
**Decision — key on the state, not the trigger (spec §3):**
- New `AdmissionFailure` enum (`noHost` / `quotaExceeded`), constructible from **both** triggers —
  `ControlError` (launch-time) and `FfiSessionState` (mid-session FSM) — owning the copy, icon, and
  retryability in one place. `StatusOverlay` + `TransientBanner` moved out of `PlayView` into
  `SessionOverlays.swift`; `StatusOverlay` gains an optional Retry button and a
  `StatusOverlay.admission(_:...)` constructor so both paths render the identical card.
- `AppState`: admission rejections from launch land in a new `@Published launchRejection` (not the
  generic `errorMessage`); `lastLaunch` (app + profile) is remembered; `retryLaunch(endingSessionId:)`
  optionally DELETEs the rejected session first (idempotent; for quota the old session must end
  before a new launch admits), then relaunches via the single `performLaunch` path.
- `LibraryView` presents `launchRejection` as a dimmed overlay with the shared card ("Close" +
  "Try again"); it also gains a small red `errorMessage` banner (previously library-surface errors
  like a failed refresh rendered nowhere).
- `PlayView` `.noHost`/`.quotaExceeded` now render `StatusOverlay.admission`; `.noHost` gets Retry
  (teardown → DELETE → relaunch same app+profile — a new signaling token requires a new launch).
**Retry affordances per contract:** `no_host_available` is a retryable code ⇒ Retry button. Quota is
retryable only once one of the caller's own sessions ends; the proper "stop an existing session"
link needs `GET /v1/sessions` which the core does not expose (spec §2.1 ◑) ⇒ quota stays copy-only,
noted as core-gated follow-up.
**Verified:** `swiftc -typecheck` PASSED (typecheck-macos-shell.sh); `cargo test --workspace` 101
green; `cargo fmt --check` clean (Rust untouched). **Live verification open (host-gated):** drive a
real quota rejection (launch beyond limit) and a no-host rejection (all hosts offline) against a
live endpoint and confirm both paths show the same card + Retry relaunches.

## D13 — Multi-control-plane server switcher (spec §3.2)
**Files:** `Models/ServerStore.swift` (new), `Models/Keychain.swift`, `Models/Settings.swift`,
`Models/ControlClient.swift`, `ViewModels/AppState.swift`, `Views/AddServerView.swift` (new),
`Views/SettingsView.swift`, `Views/LoginView.swift`, `Views/LibraryView.swift`,
`QuasarClientApp.swift`
**Decisions:**
- **`ServerStore`** (new `ObservableObject`): `[ServerEntry {id: UUID, name, url, lastUsedAt,
  minClientVersion, latestClientVersion}]` + `activeServerId`, persisted as JSON under
  `quasar.servers` / `quasar.activeServer` in UserDefaults (non-secret — credentials never here).
  Add / update / remove / reorder (`onMove`) / setActive all persist. The per-server
  `min/latestClientVersion` fields are recorded from every login response so the Phase-4
  hard-gate/soft-warn decision can be made **per server** (spec §2.5/§3.2) — stored now, consumed
  in Phase 4.
- **Keychain keyed per server:** item `account` = server UUID (service unchanged). Removing a
  server deletes its credential; logout deletes only the active server's. Legacy single item
  (`account:"bearer"`) readable/deletable only for migration.
- **Migration:** first run with no stored list reads the legacy `quasar.serverURL`, creates one
  entry ("Default"), moves the legacy Keychain token to its per-server item, deletes both legacy
  artifacts. Fresh install (no legacy URL) starts with an **empty list → onboarding**; this
  removes the old hardcoded aux-infra-rig default URL (`Settings.serverURL` deleted) — first-run now
  goes through add-server instead of pointing at a baked-in LAN IP.
- **Add-server flow** (`AddServerView`, doubles as first-run onboarding via `RootView` when the
  list is empty): name + URL + credentials → `ControlClient.probe()` (new: unauthenticated
  `GET /v1/me`; any HTTP status incl. the expected 401 proves reachability, only transport errors
  throw) → `login` → only then persist entry + token + handshake state and adopt as active.
  Nothing is committed on failure, so a typo'd URL / bad credential never leaves a broken entry.
- **Switching** (`AppState.switchServer`): explicit action (Settings row button or the library
  header's server menu, shown when ≥2 servers). If a session is live, it is DELETEd via the *old*
  server's client (captured before the swap) — spec's "tears down any active session cleanly";
  the route change also unwinds PlayView (media stop via `onDisappear`). The new server's stored
  token is restored and validated by listing (→ library) else → login. Per-server state
  (`user`/`apps`/errors/`lastLaunch`) is cleared on every swap.
- **`ControlClient` rebuilt per switch** (new actor instance) instead of mutating
  `setBaseURL` — no token/URL cross-contamination between servers; `setBaseURL` remains but is
  no longer used by the shell.
**Verified:** `swiftc -typecheck` PASSED; `cargo test --workspace` 101 green (Rust untouched).
**Live verification open (endpoint-gated, user has two live control planes):** add both servers via
onboarding + Settings; independent sign-ins; switch while idle (library swaps) and mid-session
(session DELETEd on the old server); remove-server deletes its Keychain item; legacy migration from
a pre-switcher install.

---

## Session 4 (user live-test feedback round 1)

**User findings on D13:** migration worked (aux-infra); add + switch to a second endpoint (unraid)
worked; remove-server worked. **Fail:** switching back to a previously-signed-in server landed on
the login screen — the user expects no re-auth once a server's login details were given.
**Streaming findings (Quasar Stream Diagnostics app, both endpoints):** regular stutter in the
video feed; uncaptured mouse still moves the streamed cursor, unsynced from the local cursor.

## D14 — Silent re-login (per-server saved credentials), uncaptured absolute mouse, server-rail landing
**Files:** `Models/Keychain.swift`, `Models/ServerStore.swift`, `ViewModels/AppState.swift`,
`Media/InputCapture.swift`, `Views/HomeView.swift` (new), `Views/LibraryView.swift`,
`Views/SettingsView.swift`, `Views/LoginView.swift`, `QuasarClientApp.swift`
**(a) Re-auth-free switching.** Root cause of the user's item 3: only the bearer token was stored;
any expired/invalid token forced manual re-login. Now login/add-server also stores the
**credentials (email+password) per server in the Keychain** (service
`com.quasar.client.credentials`, account = server UUID — Keychain is the correct store for a
password; spec §3.2's "saved credential"). `restoreSession` tries token → on 401 or no token,
silent re-login with saved credentials → only if both fail shows login. Credential re-login 401
(password changed server-side) deletes the dead secrets so they aren't retried forever. Explicit
sign-out deletes token **and** credentials; a stale-restore guard (`control === client`) drops
in-flight restores if the user switches again mid-flight. `refreshLibraryOrLogout` deleted — its
unauthorized→logout path would now destroy saved credentials on a transient 401.
**(b) Uncaptured mouse sync.** `InputCapture.handle` forwarded relative `mm` regardless of capture
state, so the streamed cursor accumulated unsynced deltas while the local cursor was visible. Now:
captured ⇒ relative `mm` (unchanged, sub-pixel path intact); uncaptured ⇒ **absolute `ma`**
(normalized 0..1, top-left origin, converted from the event's window location into surface-view
space; nil outside the surface so motion aimed at other UI is not streamed). The wire shape
already existed (`input.rs` `ma`, FFI `mouseMoveAbsolute`) — no core change.
**(c) Server-rail landing (user UI feedback).** New `HomeView`: `NavigationSplitView` with a
server sidebar — each row shows a sign-in state dot (Keychain-backed, no network), name + URL,
hover/context-menu cog opening a per-server sheet (rename, edit URL with reconnect-on-change,
sign out, remove). Sidebar selection *is* the switch action. Detail pane = active server's library
when signed in, its login pane otherwise. Server management moved out of the Settings sheet
(toggles only now); library-header server menu removed. Native system styling throughout
(deliberate: this is a Mac utility — system sidebar idiom over custom identity).
**(d) Stutter triage (no client change):** regular stutter on BOTH endpoints matches the known
host-side keyframe cadence issue (QUASAR_GOP) from prior sessions — decode-cadence p95 spikes at
each keyframe. Check the HUD decode cadence against the host's QUASAR_GOP setting before touching
the client; the client presents what NetEQ/libwebrtc hands it.
**Verified:** `swiftc -typecheck` PASSED; rebuilt `build/macos-dev/QuasarClient.app` (ad-hoc,
dylib-linked) and relaunched — exactly 1 pid (stale-bundle hijack gotcha respected).
**Live-verified (session 5):** both endpoints added; switching between them re-auth-free (select
server → launch), no login prompt. **Still live-open:** uncaptured cursor tracks 1:1 in the
diagnostics app; captured relative behavior unchanged; stutter-vs-GOP correlation.

## D15 — Stable local signing identity (Keychain + firewall prompt storm)
**Files:** `scripts/dev/dev-cert.sh` (new), `scripts/dev/dev-app.sh` (new), `scripts/release/package-macos.sh`
**Symptom (user, session 5):** every launch of the dev `.app` prompted for the macOS Keychain
password repeatedly and for firewall network access.
**Root cause:** ad-hoc signing (`codesign --sign -`). An ad-hoc designated requirement is the
binary's **cdhash**, which changes on every rebuild, so macOS re-binds Keychain-item ACLs and the
application-firewall decision each time — every build looks like a new app. D14 made it worse by
storing a token **and** credentials per server (more items → more prompts).
**Fix:** a stable self-signed `Quasar Dev` code-signing identity (local only, never distribution).
`dev-app.sh` signs with it → designated requirement becomes `identifier "com.quasar.client" and
certificate leaf = H"…"`, constant across rebuilds, so one "Always Allow" + one firewall approval
stick. Purged the stale ad-hoc-owned Keychain items so they recreate under the stable identity.
**Latent bug fixed alongside:** `gen-bindings.sh` takes `[out_dir]` as `$1`; the existing
`gen-bindings.sh --media` call (also in `package-macos.sh`) set `OUT_DIR="--media"` → `rm -rf
"--media"` → aborted. Would have broken the **release** packaging path. Both call sites now pass
the explicit out-dir. **Live-verified:** prompts stopped after re-signing.

## D16 — Uncaptured cursor offset: aspect-fit content-rect normalization
**Files:** `Media/MetalLayerView.swift`, `Media/InputCapture.swift`
**Symptom (user, session 6):** with input uncaptured, the streamed cursor tracks the local one
but sits a ~constant ~3cm offset (leftward). D14's absolute-`ma` fix was normalizing over the full
view bounds.
**Grounding (quasar monorepo):** the host denormalizes `ma` over the **full streamed surface** —
`node-agent/src/session/input.rs`: `MouseMoveAbsolute { pointer_x: x*width, pointer_y: y*height }`
where width/height = the stream resolution. And `core/src/media_macos/metal_render.rs` sets the
`CAMetalLayer` `drawableSize` to the decoded frame pixels with **no `contentsGravity` set**, so the
drawable does not necessarily fill the view — the video is effectively aspect-fit, so full-bounds
normalization mislocates the pointer whenever the window aspect ≠ the stream aspect.
**Fix:** made presentation and input agree on aspect-fit by construction. `MetalLayerView` now sets
`layer.contentsGravity = .resizeAspect` (+ black background) — undistorted, letterboxed video.
`InputCapture.normalizedSurfacePosition` computes the aspect-fit content rect from
`CAMetalLayer.drawableSize`'s aspect ratio vs the view bounds, normalizes over that rect (not full
bounds), and drops events over the letterbox bars. Reduces to full-bounds when aspects match and
before the first frame sizes the drawable. No FFI/core change — `drawableSize` already carried the
stream resolution.
**Verified:** `swiftc -typecheck` PASSED; rebuilt + relaunched (1 pid, stable identity).
**Live-open:** confirm the streamed cursor now sits under the local cursor across the surface.

## D17 (finding, not code) — Session-trace capability (ST-01) is NOT wired into the native client
**Investigation (workspace-intelligence → monorepo grounding), answering the user's question.**
Quasar's end-to-end session trace is **ST-01** (contract, quasar#305 — signed off) + **ST-04**
(browser emitter). Shape (`protocol/control-api.md` §B, `schema.md` §`session_trace_events`/
§`session_trace_clock`, migration `0016`, `docs/session-trace/trace-format.md`):
- A *trace* is the read-time union of `session_metrics` + discrete `session_trace_events` +
  optional `session_trace_clock`, all keyed by `session_id` (no `trace_id`).
- **Client producers (owner-scoped, best-effort):**
  `POST /v1/sessions/{id}/trace/events` — batch ≤64 events / ≤32 KB, rate-limited, `client:"native"`,
  event `type` from the trace-format §3.3 allow-list (browser emits `playout.changed`,
  `client.freeze_detected`, `client.visibility_changed`, `webrtc.state_changed`); and
  `POST /v1/sessions/{id}/trace/clock` — `{client_offset_ms, uncertainty_ms}` from the ping/pong
  sync, **absent when unmeasured** (never a synthesized 0).
- **The debug capability the user means** = the admin `GET …/diagnostic-bundle` ("network, encoder,
  or client?"): it joins the agent's encode spans (`encoder.encode_ms` …) with client events +
  clock offset. It only works for the native client once the client posts its half.
## D18 — Receiver jitter-buffer + freeze stats in the HUD (stutter diagnostic, pre-GOP-A/B)
**Files:** `core/src/media_macos/latency.rs`, `core/src/media_macos/mod.rs`, `core/src/ffi_media.rs`,
`shells/macos/Sources/QuasarClient/Views/LatencyHUD.swift` (+ regenerated bindings)
**Why:** ahead of the user's live GOP A/B (D17/stutter), surface read-only libwebrtc receiver stats
so the buffer depth collapsing at a stutter is directly observable — distinguishing keyframe-burst-
vs-shallow-buffer from a host encode spike. Read-only instrumentation, **not a fix** (no client-side
playout-delay setter exists in libwebrtc 0.3.37 — see the stutter memory / D17).
**How:** the existing 1s `InboundRtp` poll in `engine_actor` now also reads `jitter_buffer_delay`/
`_target_delay`/`_minimum_delay` (cumulative seconds) ÷ Δ`jitter_buffer_emitted_count` → per-interval
average ms, plus cumulative `freeze_count`/`total_freeze_duration`, and publishes a `JitterSnapshot`
into the shared `LatencyInstrument` (`set_jitter`). `summarize()` carries it, so the existing 1s
latency ticker → `on_latency` → HUD path delivers it with no new plumbing. `None` when no frames were
emitted in the interval (a stall) — no false average. HUD adds rows: `jbuf`, `jbuf min`, `freezes`,
`freeze tot`. +1 core test (`summarize_carries_injected_jitter_snapshot`).
**Verified:** `cargo test --workspace` 101 green; `-p quasar-client-core --features media-macos --lib`
115 green (incl. the new test); clippy clean (default + media-macos); `cargo fmt --check`; bindings
regenerated; `swiftc -typecheck` PASSED; app rebuilt + relaunched (1 pid, stable identity).
**Live-open:** with the diagnostics app streaming, watch `jbuf`/`freezes` in the HUD during a stutter,
then run the GOP A/B — if freezes tick up in lockstep with the stutter and `jbuf` is near-zero, it's
the shallow-buffer interaction (native has no IL-1 absorption), pointing at the host `playout-delay`
hdrext lever rather than GOP.

## D19 — Stutter root-caused to present-path frame drops; shallow present queue
**Files:** `core/src/media_macos/mod.rs`
**Diagnosis (evidence, not assumption).** Quasar agent confirmed the host clean at 1080p60 (encode
11.8ms, 60fps flat, present σ 4.9ms, classifier 17/17) — so the stutter is client-side. Captured the
native client's own `QUASAR_MEDIA_DEBUG=1` stderr over a ~90s repro on a **ProMotion (variable-refresh)**
panel: `freezes=0`, no `slow present` (>50ms) events, inbound fps ~60, `jb` fine — but the
`decoded N frames (D stale dropped …)` line showed **~9–13% of decoded frames dropped at the present
mailbox** (steady state 3000→5700 decoded, 304→556 dropped ≈ 9.3%). Present p50 is ~3.7ms, far under
the 16.6ms frame interval, so the drops are not a slow present — libwebrtc delivers frames in **bursts**
(two within one present interval) and the depth-1 **newest-wins** mailbox discarded the older one each
burst → ~10% irregular drops → the ~1Hz judder on the variable-refresh panel. This is the metric the
HUD didn't show (jitter/freezes are receive-side; fps stays ~60 while *content* skips).
**Fix.** Replaced the depth-1 newest-wins `PresentSlot` (`Option<frame>`) with a shallow bounded FIFO
`VecDeque`, cap from `QUASAR_PRESENT_QUEUE` (default **2**; `1` = old newest-wins for A/B). A cap of 2
absorbs a burst — the older frame presents on the next tick instead of being dropped — at ≤1 frame
(~16ms) added latency, still bounded (over-cap drops oldest-first, never back-pressures decode). Worker
now drains FIFO (`pop_front`).
**Verified:** clippy clean (media-macos); builds; `cargo test --workspace` 101 green; `cargo fmt
--check`; app rebuilt + relaunched (1 pid, stderr captured for the drop-rate A/B).
**Live result (session 7):** cap 1 ~8.7% drops, cap 2 ~5.2% (halved but a persistent ~3fps
present deficit remains → ProMotion not locked to 60Hz), **cap 3 visibly smoother** per the user.
Default bumped 2→3 (evidence-backed, env-overridable, +~33ms max present latency). Residual deficit
is ProMotion rate-hunting; the true client fix if needed is display-synced present (CVDisplayLink +
fixed `preferredFrameRateRange`) — deferred pending the host-side upstream fix below.

## D20 (finding) — quasar#227 (RFI/LTR + Periodic Intra-Refresh): native client obligations
User is landing quasar#227 host-side. Client impact, grounded:
- **Periodic Intra-Refresh (the browser-reachable path): NO client change.** Intra-refresh is a
  standard H.264/HEVC coding tool; VideoToolbox decodes it transparently. It **spreads the intra
  cost across frames instead of one periodic IDR**, so it directly reduces the bursty delivery that
  the present-queue (D19) is absorbing — the upstream fix for the same stutter. Re-evaluate the
  queue default once it lands (the burst may largely vanish).
- **RFI/LTR: no client change *if* the host drives it off standard RTCP** (NACK/PLI/RPSI).
  Verified the client's only SDP munge is `reconcile_h264_profile` (rewrites `profile-level-id`
  fmtp only — `core/src/media_macos/sdp.rs`); it does **not** strip `rtcp-fb`, so `nack`/`nack pli`/
  `ccm fir` offered by the host survive the answer and libwebrtc's receive stream emits NACK/PLI on
  loss with zero client code. **Client work is required only if the host's LTR uses a *custom*
  feedback signal** (a bespoke RTCP message libwebrtc won't emit, or a DataChannel feedback family)
  — that would be a **frozen-protocol contract amendment** (Opus + human sign-off, `signaling.md`/
  `input.md`). Decision point to coordinate with the #227 agent: is the LTR ack standard-RTCP-driven
  or custom? Standard ⇒ client is already conformant; custom ⇒ new client producer + contract work.

## D17 note (continued) — native trace producer status
**Native status:** ❌ no session-trace producer in `core/src` or `shells/macos` (grep clean; the
"diagnostics" hits are the health classifier + logs). The **inputs already exist**: ping/pong
clock-offset primitive (`core/src/input.rs`, `offset = ts - (tc + RTT/2)`), the session-stats
producer + chunking (D6), and the health classifier (D7) whose transitions are natural
`client.*` events. Wiring it is a self-contained increment that mirrors D6: a `trace/events`
producer (+ native event allow-list), a `trace/clock` producer fed by the existing ping/pong, and
FFI to let the shell/engine emit events. **Contract is frozen but already amended for this (ST-01
signed off) — additive client use needs no new sign-off.** Proposed as the next Phase-2 (P9-07)
increment; not started this session.
