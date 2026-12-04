# Quasar Native Client — Full Specification

**Status:** Authoritative end-state specification. This is the single document the native
client is built and audited against. It supersedes the scattered Phase-9 ticket scopes
(P9-06 … P9-10) as the definition of "done"; the tickets remain the unit-of-work tracking,
but where a ticket scope and this spec disagree, this spec is the reference.

**Provenance.** Seeded by `docs/spec/00-completeness-assessment-2026-07-04.md` (itself a copy
of the monorepo audit `quasar` `docs/reports/audit/client-completeness-2026-07-04.md`).
Every "implemented / partial / missing" claim below was re-grounded against the current tree
(`core/`, `core/src/media_macos/`, `shells/macos/`, `harness/`) and the frozen wire contracts
in `protocol/` (submodule pinned at `5e2a28b`). Where code and the seed disagree, code wins
and the discrepancy is called out inline as **[seed drift]**.

**Contract discipline.** `protocol/` is frozen. `signaling.md`, `input.md`, `agent-api.md`,
`control-api.md`, `schema.md`, `native-client.md` may be *implemented against* freely, but any
change to an existing shape requires **Opus + explicit human sign-off** (monorepo `CLAUDE.md`).
Additive, append-only growth is the one documented exception and still wants sign-off. This
spec proposes two contract amendments (gamepad rumble/haptics, clipboard) — both are written
here as **PROPOSALS only**; `protocol/` is not edited by this spec.

---

## 1. Platform matrix

macOS is the shipping reference client and the only platform with a media path today. Every
other platform is a *shared-core-contract target*: it reuses the Rust core (`core/`) — control
client, signaling FSM, input wire, session-lifecycle FSM, capability-report builder, all exposed
over UniFFI (`core/src/ffi.rs`) — and supplies a thin native shell plus a platform media path.
The core is deliberately networking-free (`ffi.rs` module doc) and transport-free of HTTP: each
shell owns its own HTTP client and its own decode/present/audio path.

Platform priority after macOS is **iOS/tvOS** (largest reuse of the Apple/VideoToolbox/Metal
media stack; tvOS is the living-room target). Windows/Android/Linux follow as demand dictates.

| Platform | Tier | Media stack | Shell | Status | Thin-shell obligations (net-new vs core) |
|---|---|---|---|---|---|
| **macOS** | Shipping reference | libwebrtc m137 + VideoToolbox + Metal | SwiftUI (`shells/macos/`) | Vertical slice — video g2g p50 45 ms (browser 61 ms); audio wired not verified | — (this is the reference) |
| **iOS / tvOS** | Next target | Reuse VideoToolbox + Metal; `CAMetalLayer` present path ports largely intact | SwiftUI (share most of `shells/macos/` view layer) | Not started | Touch/controller input mapping; tvOS focus-engine navigation; no keyboard/mouse assumption; background/foreground lifecycle; App Store sandbox (§7) |
| **Windows** | Deferred | New: D3D11/DXVA2 or NVDEC decode + DXGI/D3D present | Win32/WinUI | Not started | Full new media path; raw-input mouse/keyboard capture; evdev-keycode mapping table (§5); HDR/VRR via DXGI; MSI/installer + update channel |
| **Android / Android TV** | Deferred | New: `MediaCodec` + `SurfaceView`/`Choreographer` | Kotlin/Compose | Not started | Full new media path; touch + controller input; Android TV leanback nav; Play-Store packaging |
| **Linux** | Reference/dev | New: VA-API / `gst` decode + Wayland/EGL present | GTK or minimal | Not started | Full new media path; closest to host stack, useful as a dev/reference client |

**Cross-platform obligations that live in the core (already shared, do not re-implement per shell):**
control-API conformance (§2), the session-lifecycle FSM and its transition table
(`core/src/session.rs:24-197`), the input wire encoding (`core/src/input.rs`), the capability-report
builder (`core/src/capability.rs`), and the version-handshake scaffolding
(`core/src/lib.rs:49`, `core/src/control/mod.rs:120`). A new platform inherits all of these for free
and must not fork them.

**Obligations the core does *not* yet provide and every shell must supply:** the
`KeyboardEvent.code` → Linux evdev keycode lookup table (§5 — absent from the repo today,
`core/src/input.rs:29-31` explicitly defers it to the shell), the display-capability probe
(macOS reads `NSScreen.main` in `shells/macos/.../CapabilityProbe.swift:72`), and the platform
decode/present/audio implementation of the media trait.

---

## 2. Contract-conformance checklist

One auditable table per frozen contract. **Surface** = the wire obligation. **Required client
behavior** = what a conformant native client must do. **Status** = current macOS reference-client
reality with `file:line` evidence. Legend: ✅ implemented · ◑ partial · ❌ missing · ⬚ out of
client scope (server/agent-internal).

### 2.1 `control-api.md` — control-plane HTTP surface

The control plane is the *only* reachable server surface (architecture invariant #1: the node
agent is never contacted directly, `control-api.md:4-5`). `agent-api.md` and `schema.md` are
entirely ⬚ out of client scope.

| Surface | Required client behavior | Status | Evidence |
|---|---|---|---|
| `POST /v1/auth/register` | Send email/username/password; handle `201`, `409 conflict`; follow with login | ✅ | `core/src/control/mod.rs` login flow; harness registers idempotently `harness/src/session.rs:119-143` |
| `POST /v1/auth/login` | Send credentials; **native SHOULD send `client_version` + `contract_version`** (P9-01); store `access_token`; honor `expires_at`; handle `401` | ◑ | `core/src/control/mod.rs:161` `login`; handshake fields sent only when `send_version_handshake=true`, default **false** (`mod.rs:120,129`) |
| `POST /v1/auth/logout` | Bearer; handle `204`; idempotent | ◑ | not surfaced in core client methods; shell-level logout only |
| `GET /v1/me` | Bearer; `200` user object | ◑ | not a distinct core method; identity carried on `AuthSession` |
| `POST /v1/me/password` | Handle `204`; **re-authenticate after** (all tokens revoked) | ❌ | no core method; forced-relogin path unhandled |
| `GET /v1/apps` (+ `GET /v1/apps/{id}`) | Parse `items[]` incl. `display_stream`; pagination (`limit`/`cursor`); handle `404` | ✅ | `core/src/control/mod.rs:175` `list_apps`, `:185` `get_app` |
| `POST /v1/sessions` (launch) | Send `app_id` (+ `profile_id` or explicit `stream`); **send `client_type:"native"`** for the H.264 main/high lift; store single-use `signaling.token`+`url`, connect promptly (≤60 s TTL); handle `409 session_quota_exceeded` / `409 profile_ineligible` / `503 no_host_available` / `503 capacity_exhausted` | ✅ | `core/src/control/mod.rs:192` `launch`; harness sends stream override `harness/src/session.rs:172-223` |
| `GET /v1/sessions/{id}` (poll) | Poll `state`/`state_detail`/`error_message` to terminal/connected; handle `403`/`404` | ✅ | `core/src/control/mod.rs:204` `get_session`; harness polls `session.rs:244-262` |
| `GET /v1/sessions` (list) | List own sessions newest-first | ◑ | no core method; not required until resume UX (§3) |
| `DELETE /v1/sessions/{id}` (stop) | Handle `202`; idempotent | ✅ | `core/src/control/mod.rs:211` `delete_session`; RAII guard `harness/src/session.rs:55-108` |
| `POST /v1/sessions/{id}/swap` | Send `{app_id}`; `202` then poll `state_detail`; **must NOT renegotiate** (defining constraint, `signaling.md:96-99`); handle `409 session_not_swappable`/`swap_exceeds_reservation` | ❌ | no core method; launcher↔game swap unhandled client-side |
| `POST /v1/sessions/{id}/stats` | POST metric batch (≤64 samples / ≤32 KB); set `"client":"native"` (unknown value **rejected**, not coerced — asymmetric vs `client_type`); handle `202`/`429` | ❌ | no core producer of live stats; **P9-07 gap** (§6) |
| `POST /v1/me/devices` | POST `device_key` + `capabilities` per `native-client.md`; best-effort (must not block sign-in); 8 KB body cap; handle `400`/`429` | ✅ | builder `core/src/capability.rs:183-234`; POST `core/src/control/mod.rs:224`; harness posts `session.rs:145-170` |
| `GET /v1/me/devices` | `200` device record or `404` | ◑ | POST path only; read-back not implemented |
| `GET /v1/me/profiles` | Read `recommended_id`/`confidence`/per-profile `eligibility`+`reasons[]`; drive pre-launch profile UI | ❌ | **not implemented in core at all** — no `/v1/me/profiles` method (**new gap, not in seed**) |
| `POST /v1/sessions/{id}/trace/events`, `/trace/clock` | POST discrete client events / clock offset (`{client_offset_ms, uncertainty_ms}`) from ping/pong; `202` | ❌ | no core trace producer |
| `GET /v1/me/storage` | Read own per-app `bytes_used`/`last_used_at` | ❌ | not implemented (low priority) |
| Admin surfaces (`/v1/apps` mutations, `/v1/hosts*`, `/v1/admin/*`) | Only if the client ships an admin role | ⬚ | out of player-client scope |

**Client-relevant status/close codes to handle** (uniform error body, `control-api.md:158-181`):
`400 validation_failed`, `401 unauthorized`/`invalid_credentials`, `403`, `404`, `409` (incl.
`session_quota_exceeded`, `session_not_swappable`, `swap_exceeds_reservation`, `profile_ineligible`),
`429 rate_limited`, `503 no_host_available`, `503 capacity_exhausted`. Retryable set:
`no_host_available`, `capacity_exhausted`, `rate_limited`, and quota errors once one of the caller's
own sessions ends.

**Known core defects on this surface** (quasar-client#9):
- `ClientConfig::base_url` is **dead config** — set (`core/src/control/mod.rs:126-131`) but never read
  by `Client::send` (`mod.rs:234-259`), which builds requests from `path` alone. Vestigial; will
  mislead the platform transport layer. **[fix in Phase 1 hygiene]**
- `(503, None) → NoHostAvailable` masking (`core/src/control/error.rs:41-44`): a bare gateway 503
  with no `error.code` is silently typed as the specific retryable admission condition
  `no_host_available`, hiding generic infra failures. **[fix in Phase 1 hygiene]**

### 2.2 `signaling.md` — WebRTC signaling (answerer)

| Surface | Required client behavior | Status | Evidence |
|---|---|---|---|
| WS connect with separate token | Connect to the launch-provided `ws://` or `wss://` endpoint; append the single-use ≤60 s token only inside the media boundary | ✅ | signaling connect in media engine `core/src/media_macos/mod.rs` |
| Answerer role | Host is offerer; client answers; input DataChannel is host-created | ✅ | `core/src/signaling.rs` pure FSM (answerer); `MediaSessionController.swift:67` doc |
| One-offer-per-PC guard | Second offer on the same PC → protocol violation | ✅ | `core/src/signaling.rs:283-299`; test `:379-401` |
| Trickle ICE both directions | Send/receive `ice`; handle `bye`/`error` | ✅ | media engine ICE handling |
| **`pc` field (separate A/V PeerConnection, #304)** | Route `offer`/`answer`/`ice` by `pc:"video"\|"audio"`; absent ⇒ `"video"`; input DataChannel on the **video** PC only; audio PC carries audio track only | ◑ **[seed drift]** | Implemented in the **impure** transport: `core/src/media_macos/mod.rs:644-650` (`audio_pc`), `:669` (`pc=="audio"` dispatch), `:745-835` (`handle_audio_signal`). **Seed claimed "client ignores `pc` entirely" — stale.** Caveats: (a) the **pure** `SignalingDriver` (`core/src/signaling.rs`) still models single-PC and never sees `pc` — the split is pre-filtered before the driver; (b) **zero unit tests**; (c) macOS-feature-gated only. Not portable to other shells as-is. |
| WS close codes | React to `4401` (bad token) / `4404` (terminal) / `4409` (unassigned, retry) / `4500` (host offline) | ◑ | close handling present; per-code UX mapping incomplete (§3) |
| No renegotiation on app swap | Swap must reuse the same PC (`signaling.md:96-99`); if impl needs a new offer, **stop and escalate** | n/a | swap not implemented client-side (§2.1) |

**Conformance risk:** the `pc` handling being hand-rolled in the async engine actor rather than in
the auditable pure FSM means it is invisible to `cargo test --workspace` and cannot be reused by the
iOS/Windows shells. Phase 1 lifts audio-PC negotiation into the pure signaling layer with tests.

### 2.3 `input.md` — input DataChannel

| Surface | Required client behavior | Status | Evidence |
|---|---|---|---|
| `mm`/`ma`/`mb`/`ms`/`k` encoding | Emit exact wire shapes; buttons in Linux input codes; keys in evdev keycodes | ◑ | `core/src/input.rs:71-146` (all five modeled + exact-JSON tested `:215-341`); **but** the `KeyboardEvent.code`→evdev table is **absent** (`input.rs:29-31` defers to shell; no shell table exists) ❌ |
| Sub-pixel relative motion | `dx`/`dy` as f64, fractional carry host-side | ✅ | `core/src/input.rs:81-96` |
| Optional `seq`/`tc` instrumentation on `mm` | May attach; host tolerates absence | ✅ | `core/src/input.rs:86-95`; tests `:229-257` |
| `ping`/`pong` clock sync | Same channel; `tc`/`ts` monotonic ms | ✅ | `core/src/input.rs:168-187` |
| Reliable+ordered DataChannel default | Accept host-offered channel config (`ordered:true`) | ✅ | channel is host-created; client attaches |
| Gamepad `gp` state-on-change | W3C Standard Gamepad layout | ◑ | wire shape modeled + tested (`core/src/input.rs:137-145`, test `:302-313`); **no capture path** (§5), reserved by design |

**Blocking gap for real keyboard input:** no evdev mapping table exists anywhere in the tree.
This is a per-shell obligation the core documents but does not fulfill. Phase 3 (shell FSM-UX)
must ship the macOS `NSEvent.keyCode`→evdev table; each future platform ships its own.

### 2.4 `native-client.md` — capability / metrics / health report (`report_version:1`)

Posted as the `capabilities` object of `POST /v1/me/devices`. A web blob is a valid minimal
native report (the subset invariant); native-only fields are additive.

| Surface | Required client behavior | Status | Evidence |
|---|---|---|---|
| `report_version`/`client_type`/`client_name`/`client_version` identity | Send `report_version:1`, `client_type:"native"` | ✅ | `core/src/capability.rs:183-234` |
| `os`/`platform` | Best-effort OS name/version/arch | ✅ | built in `capability.rs`; shell probes `NSScreen`/OS |
| `display` incl. `hdr`/`vrr` | Report geometry, DPR, refresh; `hdr`/`vrr` booleans (forward-data) | ◑ | geometry/refresh populated; **`hdr` is a struct field never assigned from real hardware** (`capability.rs:98`, `ffi.rs:46`); `vrr` not sourced — see §4 |
| `codecs` flat map (eligibility surface) + `max_decode_height` | Report `{h264,hevc,av1,vp9}` bools | ✅ | `capability.rs` (`macos_videotoolbox`) |
| `decode{}` per-codec matrix (forward-data) | HW flag, profiles, levels, max_height | ✅ | `capability.rs:183-234` (VideoToolbox true-HW flag — the native-only truth the web probe cannot give) |
| `audio{}` | channels/sample_rate/codecs | ✅ | built in report |
| `input{}` incl. `controllers[]` | raw_mouse/keyboard/high_rate_input; controller descriptors | ◑ | mouse/keyboard flags present; `controllers[]` empty until gamepad ships (§5) |
| `metrics{}` | `decode_ms`, `present_fps`, `present_interval_sd_ms`, `glass_to_glass_ms_p50/p95`, `interactive_ms_p50`, `jitter_buffer_ms`, `render_path` | ◑ | measured internally but **field names diverge** — code uses `decode_cadence_p50_ms`/`sustained_fps`/`g2g_p50_ms` (`core/src/media_macos/latency.rs:142-178`); a serde mapping to the exact wire names is required for conformance. **`glass_to_glass` is never populated in production** — `record_overlay_g2g` is called only from tests (`latency.rs:95-97,248-249`); live sessions report g2g "unavailable" |
| `render_path` string | e.g. `"webrtcbin+videotoolbox"` (free-form value) | ✅ note | code emits `"libwebrtc+videotoolbox+metal"` (`capability.rs:39,229`); contract example shows `"webrtcbin+videotoolbox"` — both legal (free string), noted so audits don't flag a mismatch |
| `health{class,reason}` self-classification | One of `smooth`/`decode_degrading`/`presentation_degrading`/`backgrounded_or_hidden`/`client_unsupported`; client-classified, server never re-derives; **must not drive ABR** | ❌ | not implemented — **P9-07 gap** (§6) |
| `profiles{}` certification map | Per-profile decode/present pass, keyed by profile id | ◑ | builder shape supports it; live certification loop not run |
| `bandwidth_kbps`/`rtt_ms` | Rough, `null` when unmeasured (never synthesize 0) | ✅ | `Measurements::new` "unmeasured→null" guard `capability.rs:116-125` |
| 8 KB body cap | Worst case ≈ 4.2 KB | ✅ | body-cap test `capability.rs:363-391` |

**Server prerequisites already merged** (do not re-scope onto the client): the `client_type:"native"`
Path-B H.264 lift (`quasar` `control-plane/internal/session/launcher.go:80-109`) and the additive
capability ingest/sanitizer (`sanitize.go`, `native.go`). The client-side *producer* of live metrics
+ health is the open work (P9-07, §6).

### 2.5 Version/capability handshake (`P9-08` / quasar#236)

| Surface | Required client behavior | Status | Evidence |
|---|---|---|---|
| Send `client_version` + `contract_version` at login | Advertise version so the server can gate/warn | ◑ | `CONTRACT_VERSION="p9-01"` (`core/src/lib.rs:49`); sent only when `send_version_handshake=true`, default **false** (`core/src/control/mod.rs:120,129,163-166`) |
| Consume `min_client_version`/`latest_client_version` | Below floor → hard-gate "update required"; below latest → soft-warn "update available"; else proceed | ❌ | fields decoded onto `AuthSession` (`core/src/control/model.rs:36,39`) but **never read/compared** anywhere; no UX (§3) |

**FSM-drift note (quasar-client#9):** ticket #9 flags that from `Reconnecting`, wildcard arms in
`core/src/session.rs` admit backward transitions the documented table marks `—`. A line-by-line
re-read of the current tree (`session.rs:24-41` table vs `next()` `:148-197`) found the table and
code **in agreement**. Treat #9's drift item as *needs re-verification against the exact commit that
raised it*; the current tree appears reconciled. The dead `base_url` and `(503,None)` items from #9
remain valid (§2.1).

---

## 3. UX specification — session-FSM state → screen matrix

The session-lifecycle FSM (`core/src/session.rs:51-80`) has 11 states. Today the SwiftUI shell
renders **all 11** — but as one generic `StatusOverlay` card layered on the play screen
(`shells/macos/.../PlayView.swift:144-195`, component `:199-221`), not as state-appropriate
screens. **[seed drift]** The seed said "no screens for queued/no-host/quota/host-lost/reconnecting";
the accurate statement is *every state is handled by one undifferentiated overlay, and several need
richer, state-specific UX*. This section is the target end-state.

There are also **two divergent code paths** producing near-identical text: launch-time admission
rejection surfaces as an `errorMessage` string in `AppDetailView` (`ControlError.noHost`/
`.quotaExceeded`, `shells/macos/.../ControlModels.swift:126-145`), while the *mid-session* FSM
`NoHost`/`QuotaExceeded` states surface as `PlayView` overlays. The spec requires these be
**reconciled to one presentation** keyed on the state, not the trigger.

| FSM state (`session.rs`) | Screen / surface | Required UX (end-state) | Current | Evidence |
|---|---|---|---|---|
| `Queued` | Launch progress | Queue position if known; cancel affordance | generic overlay "Starting…" | `PlayView.swift:146-151` |
| `Assigned` / `Starting` | Launch progress | "Preparing host…" with spinner; timeout → error | generic overlay | `PlayView.swift:146-151` |
| `Running` (pre-first-frame) | Connecting | "Waiting for first frame" + watchdog timeout | overlay | `PlayView.swift:152-160` |
| `Running` (post-first-frame) | Live | Metal surface, no chrome; HUD on toggle | ✅ live surface | `PlayView.swift:158-159` |
| `Reconnecting` | Reconnect banner | **Non-blocking** banner over last frame; retry countdown / backoff; auto-resolve on ICE restart | generic overlay, no countdown | `PlayView.swift:161-164` |
| `NoHost` | Error | "No host available"; **retry** (retryable code); back to library | overlay + return only | `PlayView.swift:165-169` |
| `QuotaExceeded` | Error | "Session limit reached"; link to stop an existing session | overlay + return | `PlayView.swift:170-174` |
| `HostLost` | Error | "Host lost"; offer relaunch (new session) | overlay + return | `PlayView.swift:175-179` |
| `Failover` | Transition | "Moving to a new host…" progress; **no dead-end** | overlay, **no return affordance** (inconsistent) | `PlayView.swift:180-183` |
| `Stopped` | Terminal | "Session ended"; back to library | overlay + return | `PlayView.swift:184-188` |
| `Failed` | Terminal | "Session failed" + `error_message`; relaunch | overlay + return | `PlayView.swift:189-193` |

### 3.1 Per-screen error / empty / loading states

| Screen | Loading | Empty | Error | Current |
|---|---|---|---|---|
| Login | spinner on submit | — | red banner (`LoginView.swift:32-38`) | ✅ |
| Library | `ProgressView` (`LibraryView.swift:19-20`) | distinguishes empty-library vs no-search-match (`:21-27,86-98`) | needs a load-failure + retry state | ◑ |
| App detail | — | — | launch error banner (`AppDetailView.swift:52-54`) | ◑ (reconcile with §3, above) |
| Play | FSM overlays (§3) | — | FSM overlays | ◑ |

### 3.2 Multi-server / multi-host UX  **[product decision]**

**Model: multiple control-plane endpoints (server switcher).** The user can add, name, and switch
between several control-plane endpoints (self-hosted + hosted), each with its own stored credential.
This is a net-new surface: today the shell holds exactly one `serverURL`
(`shells/macos/.../Settings.swift:14-16`), applied app-wide via `AppState.applyServerURL()`
(`.../AppState.swift:39-42`) — ❌ no server list, no per-server auth, no onboarding.

Required end-state:
- A **server list** (add / edit / remove / reorder), each entry `{name, control-plane URL, saved
  credential ref (Keychain), last-used}`.
- An **onboarding / add-server** flow: enter URL → validate reachability (`GET /v1/me` or a health
  probe) → login → persist.
- One **active** server drives the library/launch session; switching servers is an explicit action
  and tears down any active session cleanly (`DELETE /v1/sessions/{id}`).
- Per-server capability/handshake state (a server may be older/newer — §2.5 gating is per-server).
- Keychain items keyed per server (extend `Keychain.saveToken`, `shells/macos/.../Keychain.swift:9-58`).

Multi-*host* within one control plane stays server-scheduled — the client does **not** pick hosts
(architecture invariant); the FSM `Failover`/`HostLost` states are the only host-mobility surface.

### 3.3 Resume entry points

❌ Absent today: `AppState.route` is only `.login/.library/.play` (`AppState.swift:10-14`); on relaunch
with a valid token the app lands on `.library` (`:30-35,100-111`); no persisted session id, no
"reconnect to session X." Required end-state, bounded by the Phase-1 signaling limitation
(`signaling.md:162-179`): a full PeerConnection loss cannot be transparently reconnected because a
signaling token is minted only by launch and is single-use. So:
- **Transient blip / ICE failure (PC alive):** handled by WebRTC ICE restart — surface as the
  `Reconnecting` banner (§3), no new UX.
- **Full PC loss:** the honest end-state is a **"Session interrupted — relaunch"** entry that starts
  a *new* session (new id), clearly communicating the running app is lost. A transparent resume
  requires the sketched additive `POST /v1/sessions/{id}/signaling-token` server work
  (`signaling.md:181-190`) — out of client scope until that lands; the spec reserves the resume UX
  slot for it.

### 3.4 Compatibility / handshake screens (P9-08)

❌ No user-facing version-mismatch UX exists — the only "mismatch" strings are UniFFI binding-ABI
guards (`quasar_client_core.swift:2641,2708`, a developer crash). Required end-state (§2.5, §6):
- **Hard-gate** (below `min_client_version`): blocking "Update required" screen; no launch path;
  link to the update channel (§7).
- **Soft-warn** (below `latest_client_version`): dismissible "Update available" banner; launch still
  allowed.
- Both driven by the login response fields already decoded but currently inert
  (`core/src/control/model.rs:36,39`). Rendered per active server (§3.2).

---

## 4. Media pillars

### 4.1 Audio (incl. separate-PC, #304)

**Status: real Core Audio path exists, runtime playback never verified.** **[seed drift — nuance]**
The seed's "compile-only" is literally the module's own doc comment (`core/src/media_macos/audio.rs:1-3`),
but real wiring exists: `CoreAudioSink` drives a genuine `AudioUnit` with a ring buffer
(`audio.rs:86-204`), constructed in the FFI session builder with a `NullAudioSink` fallback on
device-open failure (`core/src/ffi_media.rs:253-269`). Opus decode is **not** client code —
libwebrtc decodes internally and hands PCM to `NativeAudioStream` (`mod.rs:618-620`, `audio.rs:5-8`).

Two hazards to close:
1. **Two session builders diverge:** one path plugs in the real `CoreAudioSink`
   (`ffi_media.rs:256`), another hard-wires `NullAudioSink` (`core/src/media_macos/mod.rs:1082`).
   The verified path must be the only path the shell can construct.
2. **No end-to-end verification:** neither shell nor harness ever exercises audio — `grep -i audio`
   is empty across `shells/macos/Sources` and `harness/src`. There is no mute/volume/device UI and
   no audio metric. Audio is not "done" until a human hears it and the harness asserts it.

**Separate audio/video PeerConnection (`pc`, #304).** Implemented (§2.2): the client creates a second
PeerConnection for audio (`mod.rs:644-835`), matching the host's two-`webrtcbin` model that reclaims
~15 ms of A/V-clock-coupling latency on the video PC. The video PC carries video + the input
DataChannel; the audio PC carries only the audio track; `pc`-absent ⇒ video (backwards-compatible).
Debt: hand-rolled in the impure actor, no tests, not in the pure FSM, macOS-only (§2.2 risk).

**Playout boundary vs libwebrtc (NetEQ).** The client owns **no** jitter buffer or adaptive playout —
that is libwebrtc/NetEQ's, by design. The ownership boundary is `NativeVideoStream`/
`NativeAudioStream::next()` (`mod.rs:538` video, `:618-620` audio): everything upstream (jitter
buffering, NetEQ, RTCP A/V sync) is libwebrtc; the client receives already-decoded frames/PCM and only
presents them. The reported `jitter_buffer_ms` is the depth libwebrtc holds, read out — not a client
control. A future frame-boundary transport (WebTransport/WebCodecs) would move this boundary and is a
new `render_path` value, not a change here (`native-client.md:70-73`).

### 4.2 Display: fullscreen / HDR / VRR / multi-display

| Feature | Required | Current | Evidence |
|---|---|---|---|
| Fullscreen | Toggle to borderless fullscreen | ✅ wired | `PlayView.swift:138-139` (`toggleFullScreen`) |
| HDR | Detect HDR display; report `display.hdr`; (later) request HDR decode/present | ◑ field declared, **never assigned from hardware** | `capability.rs:98`, `ffi.rs:46` |
| VRR / ProMotion | Detect variable refresh; report `display.vrr`; pace present to it | ❌ **no code at all** | zero hits repo-wide |
| Multi-display | Track active display; present on the right screen; handle moves | ❌ absent | only `NSScreen.main` read once for the probe, `CapabilityProbe.swift:72` |

Capability-report `hdr`/`vrr` are forward-data with no server consumer yet, so the near-term
requirement is **honest reporting** (populate `hdr`/`vrr`/`refresh_hz` from a real display query),
not consumption. Present-time HDR/VRR handling is deferred but the probe must stop declaring
unverified values.

### 4.3 Metrics measurement

Live: sustained fps, decode cadence p50/p95, present-interval σ — computed
(`core/src/media_macos/latency.rs:110-146`) and shown in the HUD (`MediaSessionController.swift:107-110`
→ `LatencyHUD.swift`). Not live: **true glass-to-glass** — `record_overlay_g2g` has no production call
site (`latency.rs:95-97`, test-only `:248-249`), so every real session reports g2g "unavailable"
(`latency.rs:120-137`). The harness p95 gate on cadence is active
(`harness/src/gate.rs:59,130-137`); the g2g gate is dormant until an overlay feeds it
(`gate.rs:152-159`, `main.rs:251-253`). Wire-name mapping to `native-client.md` metric fields is
still required (§2.4).

---

## 5. Input roadmap

**Done:** keyboard + mouse wire encoding (`core/src/input.rs:71-146`), sub-pixel relative motion,
`ping`/`pong` clock sync, optional `seq`/`tc` instrumentation. **Blocking gap:** the
`KeyboardEvent.code`→evdev keycode table is absent (§2.3) — a per-shell obligation; macOS must ship
`NSEvent.keyCode`→evdev before keyboard input is real.

### 5.1 Gamepad — v1 scope: full (rumble + haptics + per-pad)  **[product decision — PROPOSAL]**

The capability report already models rich controllers (`native-client.md:109-117`:
`controllers[]{type,rumble,haptics,player}`), and the `gp` message shape is modeled and tested
client-side (`core/src/input.rs:137-145`) but has no capture path (reserved by design). v1 targets
**full fidelity**: W3C-Standard-Gamepad button/axis state *plus* dual-rumble, DualSense
haptics/adaptive-triggers, and per-player routing.

Existing `input.md` covers only the **client→host `gp` state** message (`input.md:27`). Full v1
requires a **reverse-direction host→client channel** for rumble/haptics — which `input.md` does not
define. **This is a frozen-contract amendment and is written here as a PROPOSAL only; `protocol/` is
not edited.** Amendment sketch for sign-off (Opus + human, per `CLAUDE.md`):

```
# PROPOSED input.md amendment — gamepad force-feedback (host -> client)
{ "t": "rumble", "i": 0, "low": 0.6, "high": 0.3, "duration_ms": 200 }   // dual-rumble
{ "t": "haptic", "i": 1, "left_trigger": {...}, "right_trigger": {...} }  // DualSense adaptive triggers / haptics
```
- Additive, optional, backwards-compatible: a client that ignores these degrades to no force-feedback.
- Carried on the input DataChannel (video PC), same channel as `gp`.
- `i` matches the `player` index in the capability report's `controllers[]`.
- Client advertises support via the capability report (`controllers[].rumble/haptics`) so the host
  only sends what the pad accepts.

**v1 acceptance:** enumerate connected controllers into the capability report; send `gp` on state
change; receive and actuate `rumble`/`haptic`; per-player index routing verified with two pads.
Deferred until the amendment is signed off — the client build lands the capture + report first
(no contract change), force-feedback follows the sign-off.

### 5.2 Clipboard — PROPOSAL only (no contract surface exists)

No clipboard surface exists in any contract. Proposed as a **new additive DataChannel message
family**, PROPOSAL only, not added to `protocol/`:

```
# PROPOSED clipboard contract (bidirectional, input DataChannel or a new "clipboard" channel)
{ "t": "clip_offer", "formats": ["text/plain"], "seq": 3 }   // sender advertises available data
{ "t": "clip_req",   "seq": 3, "format": "text/plain" }      // receiver requests it
{ "t": "clip_data",  "seq": 3, "format": "text/plain", "data": "<base64>" }
```
Open questions to resolve before any sign-off: direction(s) supported, size caps, format set
(text-only v1), and a security model (clipboard is sensitive — explicit user gesture, no silent
sync). Parked as a future track; not on the phased plan below.

---

## 6. Observability & telemetry parity (P9-07 — first increment)

The native client must speak the same telemetry language as the web client so one dashboard covers
both. P9-07 (quasar#241) is the **first increment** and has three client-side deliverables plus one
server prerequisite:

1. **Capability report at login** — post native-only truths the web probe cannot give:
   `decode.<codec>.hw` (real VideoToolbox HW-vs-SW), real `jitter_buffer_ms`, and
   `render_path`. The builder exists (`core/src/capability.rs:183-234`); the gap is (a) the metric
   **wire-name mapping** (§2.4 — code emits `decode_cadence_p50_ms`/`g2g_p50_ms`, the contract wants
   `decode_ms`/`glass_to_glass_ms_p50`) and (b) sourcing display `hdr`/`vrr` honestly (§4.2).
2. **Live metrics streaming** — `POST /v1/sessions/{id}/stats` with `"client":"native"` so rows land
   `source:"native"`; carry g2g p50 **and** p95 (the native spike's residual was a p95 tail),
   `present_interval_sd_ms`, `decode_ms`, `jitter_buffer_ms`. ❌ no core stats producer today (§2.1).
   Requires wiring true glass-to-glass first (§4.3 — currently unmeasured in production).
3. **Health self-classification** — port AS10-11 `ClientHealth`: `smooth` / `decode_degrading` /
   `presentation_degrading` / `backgrounded_or_hidden` / `client_unsupported`; hidden-first;
   recovery-on-success; client-classified and server-stored-verbatim; **must not drive ABR**. ❌ not
   implemented (§2.4).

**Server prerequisite (not client work):** migration to widen `session_metrics.source` CHECK to
include `'native'`, plus the stats handler mapping `client:"native"→source:"native"`. **The seed and
P9-07 doc call this "migration 0014" — that number is stale.** The monorepo migrations directory
already uses `0014` for `app_host_delete_cascade` and the head is `0018`; the P9-07 migration will be
**0019 or later**. Cite it as "the P9-07 source-widening migration," not a fixed number. The additive
capability *ingest* (sanitizer, `NativeCapabilities` view) is already merged
(`quasar` `control-plane/internal/devices/sanitize.go`, `native.go`) — no client dependency there.

**Acceptance (P9-07 increment):** a native session produces a `user_devices` capability row with
`hw:true` where true; live `session_metrics` rows tagged `source:"native"` with p50+p95 g2g; a health
class visible to the admin drill-down; unit tests for the classification state transitions; harness
asserts the metric fields are emitted with contract wire-names.

---

## 7. Distribution & update channel

**Normative channel: Sparkle over the existing notarized `.dmg`.**  **[product decision]**
The tag-driven notarized `.dmg` release workflow is already built and closed (P9-10). The shipping
update path layers **Sparkle** on top of it: self-hosted appcast, signed updates, in-app
"update available / update required" prompts wired to the handshake (§3.4, §2.5). Full control, no
store cut, ships now.

- **Versioning is tied to the handshake.** The Sparkle appcast version, the `client_version` sent at
  login (`core/src/lib.rs`), and the server's `min_client_version` / `latest_client_version` floors
  are one line: soft-warn (below latest) shows Sparkle "update available"; hard-gate (below min)
  blocks launch and forces the Sparkle update. This is the mechanism that keeps an un-force-updatable
  fleet compatible with a frozen-but-evolving contract (additive-only + login handshake).
- **Mac App Store** is a documented **future** variant, not the shipping target. Enumerated deltas
  when it lands: sandbox entitlements (network client, no raw input escapes), **no Sparkle** (MAS
  owns updates — the handshake soft-warn/hard-gate must degrade to "please update in the App Store"),
  Keychain access groups, and notarization subsumed by App Review. The handshake UX (§3.4) must
  therefore not hard-depend on Sparkle being the updater.
- **Per-platform** (§1): Windows → MSI + its own updater; iOS/tvOS/Android → their stores. The
  handshake contract is identical everywhere; only the updater differs.

---

## 8. Phased implementation plan

Ordering optimizes for turning the scaffolded vertical slice into verified, observable product
before adding surface area. Each phase is independently landable, green, and committed before the
next (git working contract). Phases 1–4 are the "make macOS real" spine; 5–6 add reach.

### Phase 1 — `pc` audio + runtime-verified audio  *(highest priority)*
Make audio real end-to-end and pay down the `pc` debt while doing it.
- Lift audio-PC negotiation from the hand-rolled actor (`core/src/media_macos/mod.rs:644-835`) into
  the **pure signaling layer** with unit tests; make the `pc`-routed handshake auditable and portable.
- Collapse the two session builders so the shell can only construct the **real** `CoreAudioSink` path
  (remove/guard the `NullAudioSink` builder at `mod.rs:1082`; keep it as an explicit test/headless opt-in).
- Surface audio in the shell (mute/volume; later device pick) and add an audio assertion to the harness.
- Hygiene (quasar-client#9): delete dead `base_url` (`core/src/control/mod.rs:126-131`); fix
  `(503,None)→NoHost` masking (`core/src/control/error.rs:41-44`) to distinguish a coded admission 503
  from a bare gateway 503.
- **Acceptance:** a human hears game audio in a live macOS session; harness fails if the audio track
  is silent/absent; audio-PC handshake covered by `cargo test --workspace`; A/V sync sane; #9 items closed.

### Phase 2 — Observability parity (P9-07 first increment)
- Wire **true glass-to-glass** into production (feed `record_overlay_g2g` from a real overlay/timestamp
  path, not just tests) so metrics are honest (§4.3).
- Add the metric **wire-name mapping** to the contract fields (§2.4); source display `hdr`/`vrr`
  honestly (§4.2).
- Build the **live-stats producer** (`POST /v1/sessions/{id}/stats`, `client:"native"`) and **health
  self-classification** (§6).
- Coordinate the server source-widening migration (0019+, not "0014").
- **Acceptance:** the P9-07 acceptance bullets in §6, all green including the harness metric-emission check.

### Phase 3 — Shell FSM-UX completion (P9-06 / quasar-client#4)
- Replace the single generic overlay with **state-appropriate UX** for all 11 states (§3): reconnect
  banner with backoff, failover progress with no dead-end, retry on retryable admission codes.
- **Reconcile** the launch-time vs mid-session no-host/quota code paths to one state-keyed presentation.
- Ship the **evdev keycode table** (`NSEvent.keyCode`→evdev) so keyboard input is real (§2.3, §5).
- Add per-screen error/empty/loading states (§3.1); library load-failure + retry.
- Build the **multi-control-plane server switcher** (§3.2): server list, add-server onboarding,
  per-server Keychain + handshake state.
- Add the **resume** entry point (relaunch-on-full-PC-loss honesty; transparent resume reserved for
  the server token work) (§3.3).
- **Acceptance:** every FSM state has state-specific UX; keyboard input verified in a real session;
  two control-plane servers added and switched with independent auth; no dead-end screens.

### Phase 4 — Version/capability handshake (P9-08 / quasar#236)
- Turn on `send_version_handshake`; consume `min_client_version`/`latest_client_version`
  (`core/src/control/model.rs:36,39`) with the three-way decision (hard-gate / soft-warn / proceed).
- Render the **hard-gate** and **soft-warn** surfaces (§3.4), per active server, wired to Sparkle (§7).
- **Acceptance:** below-floor hard-gates with no launch path; below-latest soft-warns but launches;
  no-version legacy still works; client unit tests for the three-way decision; surfaces render in SwiftUI.

### Phase 5 — Gamepad (full: rumble + haptics + per-pad)
- Land the **capture + capability report** first (no contract change): enumerate controllers into
  `controllers[]`, send `gp` on state change.
- Get the **force-feedback amendment** signed off (Opus + human, §5.1), then implement `rumble`/`haptic`
  actuation with per-player routing.
- **Acceptance:** controllers appear in the capability report; `gp` drives the game; rumble + DualSense
  haptics actuate; two-pad per-player routing verified. Blocked on amendment sign-off before FF ships.

### Phase 6 — Next platform (iOS / tvOS)
- Stand up the iOS/tvOS shell reusing the Rust core over UniFFI and the VideoToolbox+Metal path
  (§1); implement touch/controller input mapping and tvOS focus navigation; App Store packaging (§7).
- **Acceptance:** an iOS/tvOS build authenticates, lists, launches, and plays against the same core and
  contracts, passing the same conformance checklist (§2) for the surfaces it supports.

### Cross-cutting / parked (not phased)
Clipboard (§5.2 — needs a contract from scratch + a security model), TURN/WAN reach (Phase-8 server
concern; client is LAN/VPN today), transparent mid-session resume (needs the additive server
signaling-token endpoint), and Windows/Android/Linux shells (demand-driven after iOS/tvOS).
