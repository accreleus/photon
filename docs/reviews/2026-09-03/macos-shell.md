# Photon macOS shell audit — shells/macos vs `docs/spec/native-client-architecture-reset.md`

Repo: photon @ e0c1e64 (main). Read-only audit, no `workspace-intelligence` used.

## (a) Verdict: KEEP AND REFACTOR — but the refactor is not small

The shell's peripheral plumbing (Keychain, input capture, gamepad mapping, display-link
presentation, accessibility scaffolding, view layer) is already built against a real UniFFI
surface and is largely sound in structure. Rebuilding the shell from scratch would throw away
correct, tested code (`InputCapture`, `GamepadCapture`, `DisplayLinkPacer`, `MetalLayerView`,
`Keychain`) that has nothing to do with the actual spec violation.

The actual problem is narrower and more serious: **the shell talks to the legacy `ffi.rs` /
`ffi_media.rs` surface, not `player.rs`.** `core/src/player.rs` (1329 lines: `Player`,
`PlayerState`, `PlayerAction`, `MediaSession`, `SessionRecovery`, `ControlPlane`/`MediaEngine`
traits) has **zero** `#[uniffi::export]` / `#[uniffi]` attributes — grep confirms 0 hits in
`player.rs` vs 43 in `ffi.rs` and 4 in `ffi_media.rs`. It is not reachable from Swift at all. The
generated `QuasarCore` module (`Sources/QuasarCore/quasar_client_core.swift`) only exposes
`FfiSessionRecoveryPolicy` and `MediaSession` from `ffi_media.rs`/`ffi.rs` — confirmed by the
actual link error (`swift build` fails on missing symbols `_uniffi_quasar_client_core_fn_*_mediasession_*`
and `*_ffisessionrecoverypolicy_*`, all from the legacy modules).

So: **do not rebuild the shell's UI/AppKit layer.** Do: (1) finish `player.rs`'s `Player`
state/action interface and wire `#[uniffi::export]` onto it, (2) delete `core::control::Client`
duplication or fold it under `Player`, (3) replace `ControlClient.swift` + the orchestration logic
in `AppState.swift` (`performLaunch`, `performReattach`, `restoreSession`, `retryLaunch`, `login`)
with calls through the new `Player` FFI object, (4) delete `ControlModels.swift`'s hand-rolled
`Decodable` structs in favor of whatever typed state UniFFI hands back from `player.rs`. That is a
substantial rewrite of `AppState.swift` and all of `ControlClient.swift`/`ControlModels.swift`,
but it is a rewrite of the control-plane layer, not the whole shell.

Fix the `NSAllowsArbitraryLoads` global ATS bypass (SH-01) and the missing `flagsChanged` modifier
handling (SH-02) before anything else — both are shippable-blocking regardless of the
architecture work.

## (b) Findings

| ID | Severity | File:line | Problem | Evidence | Proposed fix |
|---|---|---|---|---|---|
| SH-01 | Critical | `shells/macos/Info.plist` (`NSAppTransportSecurity`/`NSAllowsArbitraryLoads`) | Global ATS bypass permits arbitrary HTTP and weak/invalid TLS to **any** host, not just an approved LAN server. Directly contradicts the spec: "no global certificate-bypass mode," "HTTP only after a persistent LAN warning." | `<key>NSAllowsArbitraryLoads</key><true/>` at top of the plist, unscoped (no `NSExceptionDomains`). | Remove `NSAllowsArbitraryLoads`. If HTTP-to-a-specific-saved-server must be permitted, scope it per-domain via `NSExceptionDomains` set at runtime is not possible with a static plist — instead keep ATS on and, for the explicit HTTP LAN case, use `URLSession` directly against the raw HTTP URL only after `TransportSecurity`/UI warning gates it (ATS applies per-domain only for domains listed in the plist; an unscoped HTTP connection to an arbitrary self-hosted IP needs either a wildcard-free allowlist mechanism or accept that ATS must be disabled *only* for that flow, not globally — needs a design decision, but the current blanket flag is wrong regardless). |
| SH-02 | Critical | `shells/macos/Sources/QuasarClient/Media/InputCapture.swift` (whole file, no `flagsChanged` case) | Modifier keys pressed alone (Shift, Control, Option, Command, CapsLock) never generate `keyDown`/`keyUp` on macOS — only `NSEvent.flagsChanged`. The event monitor installed in `attach(to:)` only watches `.keyDown, .keyUp, .mouseMoved, ...` — no `.flagsChanged`. Spec story 33 requires "complete make/break input mapping... games do not receive missing or stuck keys," and the audit brief explicitly calls out "modifier make/break, flagsChanged" as a required behavior. | `attach(to:)` event mask list (lines ~59-68) omits `.flagsChanged`; no `flagsChanged`/`modifierFlags` handling anywhere in the 312-line file (confirmed via grep). | Add a `.flagsChanged` case to the monitor mask and diff `event.modifierFlags` against the last-seen mask to synthesize evdev key make/break for `KEY_LEFTSHIFT`/`KEY_LEFTCTRL`/`KEY_LEFTALT`/`KEY_LEFTMETA` etc. (and right-hand variants where NSEvent's `keyCode` disambiguates), tracked in `heldKeys` the same as normal keys so `releaseHeldInputs()` covers them on teardown. |
| SH-03 | High | `core/src/player.rs` (entire file) vs `shells/macos/Sources/QuasarClient/ViewModels/AppState.swift`, `Models/ControlClient.swift` | The spec's deep shared-policy module (`player.rs`: `Player`, `PlayerState`, `PlayerAction`, `SessionRecovery`, `ControlPlane`/`MediaEngine` traits) is not exported via UniFFI at all (0 `#[uniffi::export]` hits) and is therefore dead code from the shell's perspective. The shell instead reimplements login/library/launch/session/signaling/reconnect orchestration directly in Swift over the legacy `ffi.rs`/`ffi_media.rs` surface, exactly the "callers... orchestrate protocol steps themselves" pattern the spec forbids. | `grep -c 'uniffi::export\|#\[uniffi'` → `ffi.rs`=43, `ffi_media.rs`=4, `player.rs`=0. `ControlClient.swift:21-27` doc comment: "mirroring the endpoint subset in `core::control::mod` but implemented in Swift because the shell owns the control plane." `AppState.swift` contains `performLaunch`, `performReattach`, `restoreSession`, `retryLaunch`, `login`, `switchServer`, `observeSessions` — all direct HTTP-driven state transitions, not effects returned by a Rust interface (only `recoveryPolicy.dispatch` on `FfiSessionRecoveryPolicy` — a narrow terminal/selection filter — is delegated). | Finish and export `player.rs`'s `Player::dispatch(PlayerAction) -> PlayerState` via `#[uniffi::export]`; move login/launch/session/signaling/reattach/retry logic there; collapse `AppState` to a thin adapter that dispatches actions and renders `PlayerState`. |
| SH-04 | High | `core/src/control/mod.rs` (`Client`, ~1217 lines) vs `shells/macos/Sources/QuasarClient/Models/ControlClient.swift` (302 lines) | Two independent, hand-maintained control-plane HTTP clients cover the same endpoint set (`login`, `list_apps`/`listApps`, `launch`/`launch`, `list_sessions`/`listSessions`, `get_session`, `reconnect_signaling`/`reconnectSignaling`, `delete_session`/`deleteSession`, `post_device_capabilities`/`postDeviceCapabilities`). Rust's is unit-tested against an injectable `HttpTransport`/`MockTransport`; Swift's independently implements URLSession request building, status mapping, and admission-error classification (`mapStatus`, `ControlClient.swift:229-238`) that duplicates whatever `core::control::error::ApiError`/`LaunchError` already model. | `control/mod.rs:1-30` endpoint list vs `ControlClient.swift`'s identical method set. | One control-plane implementation. Since `player.rs`'s `ControlPlane` trait already exists as the abstraction point, wire `core::control::Client` as its production implementation and delete `ControlClient.swift` once `player.rs` is exported (see SH-03). |
| SH-05 | High | `shells/macos/Sources/QuasarClient/Models/ControlModels.swift` (240 lines: `User`, `AuthSession`, `LibraryApp`, etc., hand-written `Decodable`) | The spec requires control models generated from the pinned `protocol/openapi.yaml` blob, "Hand-model signaling, input, lifecycle, and media behavior" only — control models are explicitly *not* meant to be hand-modeled. Rust already migrated off hand-rolled models to OpenAPI-generated ones (`control/mod.rs`'s own comment: "`control/model.rs`'s hand-rolled structs were deleted in favour of them" — Track A3). Swift never got the equivalent migration and still hand-writes wire structs, with its own `CodingKeys`, independently of the canonical schema — a second drift surface if the OpenAPI contract changes. | `ControlModels.swift:3-8` (`struct User: Decodable`), similar hand-rolled `AuthSession`, `LibraryApp` with manual `CodingKeys`. | Once control orchestration moves behind `player.rs` (SH-03), typed state comes back through UniFFI-generated types instead of Swift decoding raw JSON; delete `ControlModels.swift`. |
| SH-06 | High | `shells/macos/Sources/QuasarClient/Models/TransportSecurity.swift` (85 lines, whole file) + `ControlClient.swift` (`mapTransport`, lines 240-255) | No custom-CA or certificate-pinning support anywhere in the shell. Spec story 5 requires "trust that authority or a pinned certificate, so that self-hosting does not require disabling certificate verification." `TransportSecurity` only validates URL *structure* (scheme/host/no-embedded-credentials); there is no `URLSessionDelegate` method for `didReceive challenge`/`URLAuthenticationChallenge`/`SecTrust` evaluation anywhere in the shell (grep for `didReceiveChallenge`/`SecTrust`/`pinned`/`customCA` across `Sources/QuasarClient` returns nothing relevant — the only "pinned" hits are unrelated display-link comments). A self-signed cert or private CA currently just fails as `.certificate` (mapped from `URLError.serverCertificateUntrusted` etc.) with no way to add trust. | `TransportSecurity.swift` has no trust-evaluation code; `ControlClient.swift:244-251` only classifies cert failures into an error, never offers a path to add a pin/CA. | Implement a `URLSessionTaskDelegate.urlSession(_:didReceive:completionHandler:)` that evaluates the server's chain against a per-server stored pinned certificate/CA (added by explicit user action, stored alongside the `ServerEntry`), falling back to system trust otherwise — never a blanket `.useCredential` for every challenge. |
| SH-07 | High | `shells/macos/Sources/QuasarClient/Media/MetalLayerView.swift:26-27` (`makeBackingLayer`) | `layer.contentsScale` is set once, from `window?.backingScaleFactor` at layer creation, and never updated. Moving the window between displays with different backing scale (e.g. Retina laptop panel → non-Retina/lower-DPI external display, or vice versa) leaves the Metal layer's `contentsScale` stale — the audit brief specifically calls out "drawableSize on resize/backing scale, contentsScale." No `viewDidChangeBackingProperties()` override exists anywhere in `MetalLayerView.swift`. | `MetalLayerView.swift:26-27`; no override of `NSView.viewDidChangeBackingProperties()` in the file. | Override `viewDidChangeBackingProperties()` in `MetalNSView`, update `(layer as? CAMetalLayer)?.contentsScale = window?.backingScaleFactor ?? contentsScale`, and notify Rust so it can resize the drawable to match. |
| SH-08 | Medium | `shells/macos/Resources/QuasarClient.entitlements` | No sandbox, which the comment defends as intentional for a Developer ID build — reasonable for now, but it means there is currently no OS-level containment if the Rust media/decoder stack has a memory-safety bug in a native dependency (libwebrtc/GStreamer). Not wrong per se (matches the spec's Developer-ID-direct-distribution decision), but worth tracking as a standing risk once the media engine is selected, since decode surfaces are the highest-risk code being embedded. | Full entitlements file is `<dict/>` (empty), with the rationale comment. | No immediate action; revisit sandboxing (or at least hardened-runtime-only decode isolation) once the GStreamer/libwebrtc bake-off concludes and the actual decode dependency surface is known. |
| SH-09 | Medium | `shells/macos/Sources/QuasarClient/Media/InputCapture.swift:141` (`isARepeat` drop) | Auto-repeat `keyDown` events are dropped entirely ("Ignore auto-repeat to mirror discrete key events the host expects"). This assumes the *host* OS/game synthesizes its own repeat from the held key state. That is true for most games reading raw scancodes, but it silently depends on an assumption not verified against `protocol/input.md`; if the host expects the client to forward OS-level repeat cadence for some input class, this drops keystrokes. Flagged as a design assumption worth confirming against `protocol/input.md`, not a definite bug. | `InputCapture.swift:139-142`. | Confirm against `protocol/input.md` that repeat is host-synthesized from make/break state; if so, add a one-line comment citing the exact section instead of "mirror discrete key events the host expects" (which currently just asserts the assumption). |
| SH-10 | Medium | `shells/macos/Sources/QuasarClient/Media/DisplayLinkPacer.swift` (whole file) | Uses `CADisplayLink` only (macOS 14+); pre-14 (macOS 13, the shell's own stated deployment floor per this file's doc comment) silently falls back to Rust's free-running present with no pacing at all — acceptable per spec ("provisional... floor") but the fallback path is completely unexercised by anything in this repo (no `#if os` test harness, no CI gate flags "did present pacing arm on this OS"). If macOS 13 is truly a still-supported target, the unpaced path deserves at least a smoke test. | `DisplayLinkPacer.swift:17,24-40` (`guard #available(macOS 14.0, *) else { return false }`). | Either raise the deployment floor to 14+ (simplifying the class entirely — the file already says CADisplayLink is "purpose-built" and portable), or add a regression test/manual QA note for the free-running fallback path. |
| SH-11 | Low | `shells/macos/Sources/QuasarClient/Models/LibraryDebugChecks.swift:27` (`try!`) | A `try!` in a debug-only check file will crash the app on a malformed fixture instead of failing the check gracefully. Low risk since the file's name signals it's a debug/dev-time utility, but worth confirming it's excluded from release builds or wrapped for developer ergonomics. | `try! JSONDecoder().decode(...)` at line 27. | Wrap in `do/catch` and report a debug-check failure rather than crashing, or confirm the call site is genuinely unreachable in production builds. |
| SH-12 | Low | `shells/macos/Sources/QuasarClient/ViewModels/AppState.swift` (568 lines) | Growing into a god-object: owns route state, multi-server switching, auth, library loading, launch, reattach/recovery, capability reporting, and "continue playing" — 15+ public methods. Not urgent by itself, but it is exactly the surface SH-03's `player.rs` migration should shrink; flagging now so the refactor has a concrete "this file should be ~150 lines after migration" target. | Whole-file read, 568 lines, ~20 responsibilities. | Track as the primary deliverable of the SH-03 migration; no separate action needed beyond that. |

## (c) Swift responsibilities that must move to Rust (`player.rs`)

- Control-plane HTTP orchestration currently in `ControlClient.swift`: login, probe, list apps,
  list sessions, get session, launch, reconnect-signaling, delete session, post device
  capabilities — Rust already has all of this in `core::control::Client`; only the transport glue
  (`URLSession`) is legitimately Swift's.
- Session-lifecycle sequencing in `AppState.swift`: `performLaunch` (launch → route decision →
  admission-failure mapping), `performReattach` (mint signaling → route), `restoreSession`
  (token → fallback to saved credentials → route), `retryLaunch`, `automaticallyReattach`,
  `observeSessions`/`resetRecovery`. Today only the terminal-filtering/selection slice goes through
  `FfiSessionRecoveryPolicy`; the rest is Swift-side state-machine logic that duplicates what
  `player.rs`'s `SessionRecovery`/`Player::dispatch` already models (`player.rs:291-355`
  `SessionRecovery`, `RecoveryAction`, `RecoveryEffect`).
- Admission-failure → UI-state mapping (`AdmissionFailure(error:)`, referenced in
  `performLaunch`/`retryLaunch`) — this is protocol-error classification, not UI, and belongs with
  the rest of the state machine in Rust.
- Control model decoding (`ControlModels.swift`) — once orchestration moves, decoding moves with
  it; Swift should receive typed `PlayerState`/`LaunchResult`/`SessionRecord` values from UniFFI,
  not raw JSON `Decodable` structs.

## (d) Missing behavior vs spec

- **Custom CA / pinned certificate support** (spec story 5, "Secure connection policy... supports
  custom authorities or explicit pins") — absent entirely (SH-06).
- **No global TLS bypass** (spec, Implementation Decisions) — violated by `NSAllowsArbitraryLoads`
  (SH-01).
- **Persistent LAN HTTP warning** (spec story 4) — `TransportSecurity` validates URL structure but
  performs no "explicit approval after a clear warning" gate; that UI-level warning was not found
  in `AddServerView.swift` (only a placeholder string mentioning `http://host or https://host`).
  Needs verification in the add-server flow's actual submit path, but no persisted-approval flag
  (e.g. a per-server "HTTP acknowledged" bit) was found in `ServerStore`/`ServerEntry`.
- **Complete make/break keyboard mapping** (spec story 33) — modifier-only keys are unhandled
  (SH-02).
- **Backing-scale/display-move correctness** (implied by story 25, "Metal-backed presentation...
  smooth and current") — `contentsScale` goes stale on display change (SH-07).
- **Shared deep-policy module driving the shell** (Implementation Decisions: "callers do not
  orchestrate protocol steps themselves") — not met; `player.rs` isn't wired to the shell at all
  (SH-03).

## Build verification

- `scripts/check/typecheck-macos-shell.sh` **runs and passes**: builds the `QuasarCore` module from the
  generated UniFFI bindings, builds `QuasarGamepadMapping`, then `swiftc -typecheck`s all 37 app
  sources against both + AppKit/SwiftUI/Metal. Clean pass, no errors.
- `swift build` (as the script's own comments predict) **fails at the link stage**, not
  compilation: `ld: symbol(s) not found for architecture arm64` for
  `_uniffi_quasar_client_core_fn_*_mediasession_*` and `*_ffisessionrecoverypolicy_*` — the Rust
  static library isn't linked in this environment. This independently confirms the shell's actual
  FFI surface is `ffi.rs`/`ffi_media.rs` (`MediaSession`, `FfiSessionRecoveryPolicy`), not
  `player.rs` (nothing from `player.rs` appears in the missing-symbol list because nothing from it
  is exported for Swift to reference in the first place).
- One environment wrinkle hit along the way: a stale `.build/.../ModuleCache` from a prior clone
  path (`/Users/dev/code/quasar-client`) caused a PCH-path mismatch; clearing the module cache
  resolved it before the link failure above.
