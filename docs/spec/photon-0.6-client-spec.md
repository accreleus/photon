# Photon 0.6 client specification

Date: 2026-11-14. Revision 2 (owner decisions of 2026-11-14 applied). Target: Quasar `integration/0.6` @ b46c2c99, quasar-protocol ab2f4ac.

Sources are cited inline as: **[F]** quasar-0.6-features.md, **[D]** protocol-delta.md, **[W]** web-client-reference.md, **[I]** photon-inventory.md (research reports in docs/spec/photon-0.6/), plus file paths in the Photon, Quasar and quasar-protocol repositories. Numbers marked "proposed" are budgets this spec sets; numbers marked "measured" come from the cited evidence file.

Not checked while writing: the GitHub issue list (the `gh` call failed in the sandbox), so issue titles came from [I] §6 and docs/STATUS.md; P06-091 later confirmed them against GitHub (§8). The workspace-intelligence server was down and was not used. Nothing was built or run.

> **Superseded in part (2026-11-14, later the same day).** `docs/adr/0004-one-rust-ui-on-gpui.md`
> replaces owner decision 1 and key decision 2: the UI is one Rust application on GPUI, not
> native views per platform. Every SwiftUI and GTK4 section and UI ticket below is superseded and
> awaits reissue; the protocol, engine and compatibility content stands.

**Owner decisions applied in this revision.**
1. UI is native per platform. The Quasar web client is the visual and behavioural reference, not shipped code. macOS SwiftUI is the proving ground.
2. The protocol pin bump to ab2f4ac is approved, with standing approval for later bumps.
3. Android is deferred (no hardware). Its content is kept in project D, outside phase 1.
4. Photon is MIT, matching Quasar. GStreamer LGPL compliance is an engineering task.
5. Distribution: TestFlight for Apple platforms; Play Store later with Android; Linux as Flatpak if feasible, otherwise AppImage.
6. Order: M0, M1 macOS, then M2 (iOS, iPadOS, tvOS) and M3 (Linux) in parallel after the M1 verdict, then M4.

---

## 1. Summary

**Goal.** Ship Photon as the native player client for Quasar 0.6 on macOS, iOS/iPadOS, tvOS and Linux in phase 1, with Android to follow. It should look and behave like the Quasar web client, respond quickly, be consistent across platforms, and use each platform's own strengths.

**Non-goals for phase 1.**
- Android (deferred, project D).
- Administration, fleet, setup wizard, storage pages ([W] §1 "out of scope").
- WebTransport and PyroWave (phase 2; see 4.9).
- Rumble, gyro, pen, clipboard, HDR. No contract carries them ([F] §2.6, §2.7 GAP rows).
- STUN/TURN and WAN promotion. `ice_servers` are honoured when present ([F] §1 item 12).
- Windows. Intel macOS. Paid CI of any kind. Auto-update (PR #156 stays parked).

**Key decisions.**

| # | Decision | Section |
|---|---|---|
| 1 | Keep the shared Rust core and UniFFI. Linux keeps linking the core directly. Kotlin bindings come with Android. | 4.1, 4.2 |
| 2 | UI is native: SwiftUI on macOS, iOS, iPadOS and tvOS with shared views in `QuasarPlayerKit`; GTK4/libadwaita on Linux; Jetpack Compose on Android later. | 4.6 |
| 3 | The web client is the reference. Parity is checked per screen: web reference PNG and element boxes, native snapshot PNG and accessibility tree, recorded diff. | 4.6, 6.2 |
| 4 | macOS is built first. An owner visual verdict on the macOS parity report gates UI work on iOS, tvOS and Linux. The hybrid webview approach is the documented fallback if that verdict rejects the native result. | 4.6, 7 |
| 5 | Design tokens are generated from `web/src/styles/tokens.css` at a pinned Quasar SHA. | 4.7 |
| 6 | Media engine is GStreamer `webrtcbin` on every platform. iOS reuses the static path tvOS already builds. | 4.3 |
| 7 | Twelve compatibility items must be fixed and verified against 0.6 first (M0). | 2 |
| 8 | WebTransport and PyroWave are phase 2. Phase 1 must not advertise them and must tolerate their fields. | 4.9 |
| 9 | Apple distribution is TestFlight. For macOS, keep the notarised DMG as the working channel and add TestFlight as its own ticket, because TestFlight on macOS requires App Sandbox (4.8). | 4.8 |

**Size.** 93 tickets, 182.5 agent-days in total. Phase 1 is 74 tickets and 136.5 agent-days: M0 19 tickets, M1 22, M2 14, M3 8, M4 11. Outside phase 1: P2 6 tickets, D (Android) 13.

---

## 2. Quasar 0.6 compatibility

Verdict from [D] §3: every endpoint the core calls still exists at ab2f4ac, no operation was removed, and the default transport stays WebRTC, so the current core probably connects. Nobody has run it against a 0.6 server. The items below either break silently or leave the client behaving wrongly. All are core work and benefit every platform.

| # | Item | Why it matters | Fix | How it is verified | Ticket |
|---|---|---|---|---|---|
| C1 | Protocol pin 7b61258 (origin/main, amendment 34; was 14bc428 when the research ran) to ab2f4ac | Measured from 14bc428: 233 commits, 51 operations added, amendments about 45 to 69 ([D] §1, §2). Generated models are stale. Issues #279, #278. | Move submodule and `protocol.pin`, rerun `scripts/codegen/gen-api.sh`. Approved by the owner; standing approval covers later bumps. | `check-protocol-contracts.sh`; core and harness tests | P06-008 |
| C2 | Unknown fields and enum values | Generated types deny unknown fields (#277). 0.6 adds fields to Session, launch response, launch profiles ([F] §1 items 5, 6). | No `deny_unknown_fields` on response types; keep `Unknown(String)`. | Codegen test; fixtures with extra fields; `pyrowave` codec maps to Unknown | P06-009 |
| C3 | HTTPS-only credentials | Login, register and password return 403 over plain HTTP, no loopback exception (amendment 50, [F] §1 item 1). | Typed `HttpsRequired` outcome; https first; offer `GET /v1/tls/certificate.pem` for pinning. | Policy tests for the three endpoints; live sign-in to qdev | P06-010 |
| C4 | `a=fingerprint` in the answer | Missing or wrong fingerprint leaves video and audio working but silently drops the input DataChannel, microphone and RTCP feedback (amendments 29/30/43, [F] §1 item 2). Issue #274. | Assert the line per `pc` before sending the answer. | Unit test on real answers; live ping/pong within 2 s of first frame | P06-011 |
| C5 | Multiple offers per `pc` | Takeover and `restart_ice` deliver repeat offers (amendment 27). | Apply in order, newer supersedes, microphone m-line stays `sendonly`. | Transcript fixture on fake and GStreamer engines | P06-012 |
| C6 | Signaling re-attach rules | Socket loss with media intact: re-mint token, reopen, keep peer connections, do not send `restart_ice` ([D] §2). Issue #275. | Policy change plus close-code table 4401/4404/4409/4410/4500. | Policy tests; forced socket drop in a live run | P06-013 |
| C7 | 4410 and `taken_over` are terminal | One media client per session, last wins; reconnecting causes takeover loops, limited to 6 per 60 s ([F] §1 item 9). `wire.rs` drops `code` and `pc` ([D] §3 items 3, 4). | Parse `code`/`pc`; typed takeover outcomes; never reconnect after `taken_over`. | Wire fixtures; policy tests | P06-014 |
| C8 | Transport fields | Launch response gains `transport_options`; Session gains `transport*` (amendment 54). The server picks WebTransport only if the probe claims it ([D] §2). | Send `client_type: "native"`. Never send `transport` or `pyrowave`. Probe has no `webtransport`, `webcodecs`, `webgpu` keys. Refuse a non-webrtc session. | Golden launch body and probe; live launch | P06-015 |
| C9 | Launch error vocabulary | New and changed outcomes: `capacity_exhausted` with `Retry-After`, `steam_restarting`, `no_host_available`/`compat_tool_missing`, `home_in_use`, `home_host_unavailable`, 45 s closing wait ([F] §2.3). #271 `host_not_ready` must retry; #272 `stop_reason`. | One typed outcome per case with its retry rule. | Policy test per status and code | P06-016 |
| C10 | 426 on any bearer call | The floor can fire anywhere, not only at login ([F] §1 item 8). The core already parses 426 ([D] §2). | Audit the header on every request; one `UpdateRequired` state. | Test over every request builder | P06-017 |
| C11 | `device_key` and capability report | Tokens are revocable per device only with `device_key` at login (#276). H.264 main/high and HEVC/AV1 rungs need a fresh native report; PyroWave Auto reads a 10-minute window ([F] §2.1). | Send key at login; post report; refresh if older than 10 min before launch. | Golden report; device visible in Account > Devices on qdev | P06-018 |
| C12 | Stats and trace shape | Running totals since #1270; audio concealment keys since #1318 ([F] §2.4). | Update bodies; check names against `docs/session-trace/metrics.json`. | Golden body; 2xx from qdev | P06-019 |
| C13 | RTP packets at most 1200 bytes, shrinking to 900 | Default changed from about 1430 (#1131, #1134). No receiver change expected. | Check only. | Observed in conformance and impaired runs | P06-021, P06-076 |
| C14 | Empty `ice_servers`, filtered candidates | ICE servers are experimental and off by default; the agent filters candidates (#1199). | Check only: tolerate an empty list; accept servers when present. | Conformance run | P06-021 |

`native-client.md` still says H.264 only. It is stale: HEVC and AV1 are live ([F] §1 item 10). Treat the `codecs` map as the eligibility surface.

**Conformance gate.** P06-021 runs `quasar-harness trace` with the GStreamer engine against `https://qdev.example.com` and writes `docs/evidence/quasar-0.6-conformance-<date>.md`. M0 does not exit without it.

**Re-verification.** 0.6.0 is not tagged: 44 milestone issues are open and amendments 54 to 69 landed in this cycle ([F] §0). P06-082 repeats the protocol diff, the web reference capture and the conformance run when the tag exists.

---

## 3. Feature scope per platform

Priority: M = MUST, S = SHOULD, N = NICE, n/a = not applicable. Phase: 1, 2, or D (deferred with Android). A cell reads priority/phase. The Android column is kept as the target for when project D starts; nothing in it is phase 1.

| Feature | macOS | Linux | iOS/iPadOS | Android | tvOS | Source |
|---|---|---|---|---|---|---|
| Server URL, HTTPS, certificate pin | M/1 | M/1 | M/1 | M/D | M/1 | [F] §1.1 |
| Sign-in, sign-out, token in credential vault | M/1 | M/1 | M/1 | M/D | M/1 | [F] §2.1 |
| Version header and 426 handling | M/1 | M/1 | M/1 | M/D | M/1 | [F] §1.8 |
| `device_key`, native capability report | M/1 | M/1 | M/1 | M/D | M/1 | [F] §2.1 |
| Register by invite | S/1 | S/1 | S/1 | S/D | N/2 | [W] §1 |
| Home: hero, featured, shelves | S/1 | S/1 | S/1 | S/D | S/1 | [W] §1 |
| Library grid, sized artwork | M/1 | M/1 | M/1 | M/D | M/1 | [F] §2.2 |
| Sort, filter, letter index, fuzzy search | S/1 | S/1 | S/1 | S/D | S/1 (search by remote keyboard) | [W] §1 |
| Favourites, play history | S/1 | S/1 | S/1 | S/D | S/1 | [F] §2.2 |
| Game page | S/1 | S/1 | S/1 | S/D | S/1 | [W] §1 |
| Launch options cascade (codec, fps, resolution) | M/1 | M/1 | M/1 | M/D | M/1 | [W] §1 |
| Launch error vocabulary, capacity retry | M/1 | M/1 | M/1 | M/D | M/1 | [F] §2.3 |
| Loader held until game on screen | S/1 | S/1 | S/1 | S/D | S/1 | [F] §2.3 |
| Steam warm heartbeat | N/1 | N/1 | N/1 | N/D | N/1 | [F] §2.2 |
| WebRTC H.264 hardware decode | M/1 | M/1 | M/1 | M/D | M/1 | [F] §2.4 |
| HEVC hardware decode | S/1 | S/1 | S/1 | S/D | S/1 (patched plugin) | [F] §2.6, [I] §3 |
| AV1 hardware decode where the device has it | S/1 | S/1 | S/1 (A17 Pro and later) | S/D | n/a (no hardware AV1) | [F] §2.6 |
| Zero full-frame CPU copies | M/1 | M/1 | M/1 | M/D | M/1 | ADR-0002 |
| Opus stereo audio | M/1 | M/1 | M/1 | M/D | M/1 | [F] §2.4 |
| Microphone send, mute without renegotiation | S/1 | S/1 | S/1 | S/D | n/a | [W] §2 |
| Recovery ladder, in-place re-attach | M/1 | M/1 | M/1 | M/D | M/1 | [W] §2, [D] §2 |
| Takeover terminal handling | M/1 | M/1 | M/1 | M/D | M/1 | [F] §1.9 |
| App swap in session | S/1 | S/1 | S/1 | S/D | S/1 | [F] §2.3 |
| Display PATCH (stream, render, UI scale) | S/1 | S/1 | S/1 | S/D | S/1 | [W] §1 |
| Scaling modes contain, cover, stretch, integer; sharpen | S/1 | S/1 | S/1 | S/D | S/1 | [W] §1 |
| Stats and trace upload | S/1 | S/1 | S/1 | S/D | S/1 | [F] §2.8 |
| Keyboard (evdev) | M/1 | M/1 | S/1 (hardware keyboard) | S/D | N/2 | [W] §3 |
| Relative mouse with pointer lock | M/1 | M/1 | S/1 (iPadOS) | S/D | n/a | [W] §3 |
| Gamepads, W3C standard layout, multiple pads | M/1 | M/1 | M/1 | M/D | M/1 | [W] §3 |
| Touch gestures (tap, hold, drag, two-finger scroll) | n/a | N/2 | M/1 | M/D | n/a | [W] §3 |
| Direct-touch absolute mode (`ma`) | n/a | n/a | S/1 | S/D | n/a | [W] §5 |
| Virtual on-screen gamepad | n/a | n/a | S/1 | S/D | n/a | net-new, [W] §4 |
| Siri Remote pointer and focus | n/a | n/a | n/a | n/a | M/1 | 5.4 |
| D-pad remote navigation | n/a | n/a | n/a | M/D (Android TV) | M/1 | 5.4 |
| Region and input preferences applied client-side | S/1 | S/1 | S/1 | S/D | S/1 | [F] §2.2 |
| HUD: bar, Games, Input, Stats, Display | S/1 | S/1 | S/1 | S/D | S/1 (native overlay) | [W] §1 |
| HUD preferences synced (`/v1/me/ui-preferences`) | S/1 | S/1 | S/1 | S/D | N/2 | [W] §1 |
| Account: profile, password, devices, sessions | S/1 | S/1 | S/1 | S/D | S/1 (devices, sign out only) | [W] §1 |
| Appearance: theme, UI scale | S/1 | S/1 | S/1 | S/D | n/a | [W] §1 |
| Fullscreen, launch-fullscreen preference | M/1 | M/1 | n/a (always) | n/a (immersive) | n/a | [W] §1 |
| Menu bar commands | S/1 | n/a | n/a | n/a | n/a | 5.6 |
| Wake lock during session | M/1 | M/1 | M/1 | M/D | M/1 | [W] §2 |
| Background and suspend handling | n/a | n/a | M/1 | M/D | S/1 | 4.3 |
| Game Mode, display-rate matching | N/1 | N/2 | N/2 | S/D (TV mode switch) | S/1 (#268) | [I] memory, #268 |
| Local UI haptics | n/a | n/a | N/1 | N/D | n/a | 5.6 |
| Picture in Picture | N/2 | n/a | N/2 | N/D | n/a | 5.6 |
| Signed package | M/1 (notarised DMG; TestFlight build) | M/1 (Flatpak, or AppImage) | M/1 (TestFlight) | M/D (Play Store) | M/1 (TestFlight) | 4.8 |
| WebTransport | S/2 | S/2 | S/2 | S/D | S/2 | [F] §2.5 |
| PyroWave | N/2 | N/2 | N/2 | N/D | N/2 | [F] §2.6 |

---

---

## 4. Architecture

### 4.1 Core: what stays, what changes

Stays ([I] §2, §4): `player.rs` as the single policy and state machine, `control/`, `signaling.rs`, `tls_pin.rs`, `capability.rs`, `delay_budget.rs`, `playout.rs`, `stream_health.rs`, `diagnostics.rs`, `input.rs`, `keymap.rs`, `launch_options.rs`, the `MediaCandidate` seam, `wire.rs`, the OpenAPI codegen, the harness, and the shared GStreamer pipeline, audio, signaling and telemetry modules.

Changes:
- 0.6 compatibility items C1 to C12 (section 2).
- **Account, preferences and display actions** (P06-097). The Player does not model devices, `/v1/me/ui-preferences`, `/v1/me/region-input`, `/v1/me/profile-preferences`, play history, session history, password change, Steam warm, or `PATCH /v1/sessions/{id}/display`. Every native shell needs them, so they go into the Player once.
- **Capture lifecycle in policy** (P06-040). Today the macOS, iOS and Linux shells each keep a copy (architecture review 2026-09-04).
- **Input preferences in policy** (P06-039): sensitivity, raw mouse, scroll flip, Nintendo swap, Match cursor scaling ([F] §2.7).
- **Library ordering and fuzzy search in core** (inside P06-030) so each platform sorts and matches the same way as the web client.
- **Touch thresholds in core** (P06-048).
- **One engine selector.** `ffi_player.rs` lines 124 to 138 hard-wire builds other than macOS and tvOS to `NoMediaEngine`. Replace with a per-target selector (P06-045).
- **Frame-path locks** (P06-078).
- Rename the `gstreamer-macos` feature to `gstreamer-apple` when iOS joins it; `tvos-patched-applemedia` becomes `patched-applemedia` (inside P06-045).

Not changing: the Player stays synchronous and clock-driven, and the shell still supplies `HttpTransport` ([I] §2).

### 4.2 FFI

| Consumer | Mechanism | State |
|---|---|---|
| Swift (macOS, iOS, tvOS) | UniFFI proc-macro, generated into `shells/apple-shared/Sources/QuasarCore`, `QuasarCoreFFI.xcframework` | Exists ([I] §2) |
| Rust (Linux) | Direct crate dependency; no UniFFI | Exists |
| Kotlin (Android) | UniFFI Kotlin bindings from the same `ffi*.rs`, built with cargo-ndk | Deferred: P06-004, P06-065 |

Rules carried over from the reset spec: UniFFI carries low-rate typed state, actions and events. Frames, PCM, raw pointer samples and controller polling never cross it. Native surfaces attach through a small handle call (`attach_metal_layer` today).

The shared Apple state type moves into `QuasarPlayerKit` (P06-096) so macOS, iOS and tvOS drive `FfiPlayer` the same way and can share screens. P06-077 runs the lifecycle torture through the Swift bindings; the Kotlin run is part of P06-073.

### 4.3 Media engine per platform

GStreamer `webrtcbin` remains the engine (ADR-0002, provisional). Evidence: 0 full-frame copies, first frame 68 to 84 ms, decode p50 about 1.4 ms on live rigs; the libwebrtc Rust binding fails the zero-copy gate. The protocol repository's own spike ruled out str0m on p95 (`native-client.md`, "Transport model").

| Platform | Engine | Decode | State | Ticket |
|---|---|---|---|---|
| macOS | GStreamer 1.28.x from Homebrew prefix, staged into the bundle | `vtdec_hw`, patched applemedia (HEVC reorder, AV1 codec data) | Working, user-confirmed 2026-09-04 | none |
| tvOS | GStreamer 1.28.10 xcframework, static, patched applemedia | `vtdec_hw` | Built; device verification pending | P06-055 |
| iOS/iPadOS | Same xcframework (it carries iOS slices), static registration | `vtdec_hw`, patched | Not built: `NoMediaEngine` | P06-005, P06-045 |
| Linux | Runtime or bundled GStreamer 1.28 | `nvh264dec`/`nvh265dec`, VA | Smoke-tested on gpu-test; zero-copy unmeasured | P06-060, P06-092 |
| Android (deferred) | GStreamer Android (official binaries, one shared `libgstreamer_android.so`) | MediaCodec through `androidmedia`, to the SurfaceView | Nothing exists | P06-003, P06-066 |

**iOS.** Take GStreamer to iOS as the feasibility document recommends (`docs/research/ios-media-engine-feasibility-2026-09-03.md` §6). tvOS already does the hard part: `scripts/build/fetch-tvos-gstreamer.sh` pins the official 1.28.10 xcframework, and `build-gstreamer-patched-tvos.sh` links the patched plugin. The items that document marks unverified (objc2 on iOS, IOSurface API shape, AVAudioSession ownership) are the spike's job (P06-005).

**GStreamer LGPL compliance on iOS and tvOS.** The Apple mobile binaries are static-only, and LGPL 2.1 §6 requires that a user can relink. Photon is MIT (P06-090), so source is available. This is an engineering task (P06-081): publish per release the source, build scripts, patched plugin sources and a relinkable object archive of the app, with in-app notices, and test that a relink works. The alternative is a dynamic GStreamer framework, which upstream does not ship for iOS and would mean owning a Cerbero build; use it only if relinkable objects prove impractical. Engineering uses developer installs until P06-081 lands. macOS and Linux link dynamically and are not affected.

**Android (deferred).** Recommendation kept for when project D starts: GStreamer Android, path A, decided by spike P06-003.
- Why: one engine and one set of tuning; GStreamer on Android links as a shared library, so no static-link question.
- Risk: the `androidmedia` decoder renders through a SurfaceTexture and GL, which can add latency.
- Path B: keep `webrtcbin` for transport and jitter; feed depayloaded access units from an appsink to an NDK `AMediaCodec` bound to the SurfaceView's `ANativeWindow` with low-latency keys.
- Path C: libwebrtc Android SDK behind `MediaCandidate`, only if `webrtcbin` itself fails on Android.
- Go for path A: H.264 and HEVC 1080p60 in hardware, no full-frame CPU copy, decoder-queue-to-render p50 at most 12 ms and p95 at most 25 ms, first frame at most 300 ms, library at most 45 MB for arm64, 16 KB page alignment.

**Background behaviour (iOS).** The server keeps a session 120 s after loss without close ([D] §2). Policy on suspend: drop media, keep the server session, re-attach on return inside the grace period, show the ended card after it (P06-046).

### 4.4 Present path per platform

| Platform | Path | Copies | Notes |
|---|---|---|---|
| macOS | `vtdec_hw` CVPixelBuffer, IOSurface, `CVMetalTextureCache`, `CAMetalLayer` (`media_shared/metal_render.rs`) | 0 (measured, ADR-0002) | Add scaling modes and sharpen (P06-037) |
| iOS/iPadOS | Same Metal path | 0 (to prove) | P06-045 |
| tvOS | Same Metal path, retained layer | 0 (to verify on device) | P06-055 |
| Linux | Decoder GL or dmabuf memory, `gtk4paintablesink`, GTK graphics offload | Unmeasured | P06-060; reject silent software decode |
| Android (deferred) | MediaCodec output to the SurfaceView | 0 (to prove) | P06-066 |

Rule for all platforms: the video surface is a native layer below the UI. UI code never receives frames. HUD glass over video uses the platform's own blur (`NSVisualEffectView`, `UIVisualEffectView`); on Linux, where no backdrop blur of the video is available, the HUD uses the opaque `--glass` token.

### 4.5 Input per platform

All input is captured natively and handed to the core as semantic events. Wire format is `input.md` (frozen): `mm`, `ma`, `mb`, `ms`, `k`, `gp`, `ping` over the `input` DataChannel ([W] §5).

| Input | macOS | Linux | iOS/iPadOS | tvOS | Android (deferred) |
|---|---|---|---|---|---|
| Keyboard | AppKit events to evdev (exists) | GTK key events to evdev; shortcut inhibitor | `GCKeyboard` | optional Bluetooth keyboard, phase 2 | `KeyEvent` scan codes |
| Mouse | Raw relative deltas, cursor hidden (exists) | Wayland relative pointer and pointer constraints | `GCMouse` with pointer lock on iPadOS | none | Pointer capture |
| Gamepad | `GCController`, `QuasarGamepadMapping` (exists) | `gamepad.rs` (exists) | `GCController` | `GCController`, `TVControllerRouter` (exists) | `InputDevice` |
| Touch | none | none | Gesture layer on the video view | none | Gesture layer |
| Virtual gamepad | none | none | Native overlay from shared layout spec | none | Same spec |
| Remote | none | none | none | Siri Remote | D-pad remote |

Touch mapping matches the web client so behaviour is the same in a browser and in the app ([W] §3): one-finger drag is relative motion with 10 px slop; tap is left click; press and hold 500 ms holds the right button until lift; two-finger drag scrolls. Net-new on native: direct-touch absolute mode, three-finger tap to summon the HUD, and the virtual gamepad.

Virtual gamepad: a JSON layout spec in the core repository (positions as fractions of the view, sizes in points). Each platform renders it natively with generated tokens and emits standard `gp` messages as an extra pad index. It hides when a physical controller connects.

Shared policy: capture state, held-key release, zeroed pads on release, sensitivity, scroll flip, Nintendo swap and Match cursor are in the core (P06-039, P06-040).

No rumble or haptics from the host: no contract message exists ([F] §2.7 GAP).

### 4.6 UI approach

**Decision (owner, 2026-11-14).** Native platform views. The Quasar web client is the visual and behavioural reference specification. It is not shipped inside Photon.

| Platform | UI stack | Sharing |
|---|---|---|
| macOS | SwiftUI, with AppKit for window, fullscreen, menu bar and raw input | Screens and components in `QuasarPlayerKit` |
| iOS/iPadOS | SwiftUI, with UIKit for lifecycle and input | Reuses `QuasarPlayerKit` screens; phone and tablet layout variants |
| tvOS | SwiftUI with the focus engine | Reuses tokens, component kit and state; its own 10-foot layouts |
| Linux | GTK4/libadwaita (existing shell, `shells/linux`) | Tokens as generated CSS; follows macOS screens as worked examples |
| Android (deferred) | Jetpack Compose around a SurfaceView | Tokens as generated Kotlin |

**Requirement (owner's words).** "I actually want the client to feel responsive and resemble the web UI, that should feel consistent across platforms while leveraging each platform's unique ability."

**Why earlier native attempts failed, and what changes.** The SwiftUI HUD was rejected four times. The cause was process: agents have no window server, so a green gate meant it compiled, not that it looked right (memory: verify-ui-visually). Photon also once ported the wrong token block (#227). Three changes address this:
1. **Tokens are generated**, not transcribed (4.7).
2. **A shared component kit** (P06-095) reproduces the web primitives once (`primitives.css`, `components.css`), so screens are assembled from checked parts.
3. **A parity verification loop** gives agents something objective to compare against, per screen and state.

**Parity verification loop.**
1. *Reference capture* (P06-093). Playwright runs the Quasar web client from the Quasar checkout at the pinned SHA with mocked API fixtures. For each screen and state it writes a PNG and a JSON list of element roles, names and bounding boxes. Mocked fixtures are the default because they are reproducible and need no server; qdev is not used for captures.
2. *Native snapshot* (P06-094). The `HudPreview` approach (`scripts/dev/hud-preview.sh`: real views, mock data, PNG rendered in process, no screen or server) is extended to every SwiftUI screen and also dumps the accessibility tree with frames. The same fixture files feed both sides.
3. *Diff* (`scripts/design/parity-diff`). Produces a side-by-side image, a pixel-diff percentage, and a table of element offsets using a small per-screen mapping from accessibility elements to reference elements.
4. *Acceptance per screen.* Mapped elements within 4 pt of the reference in position and size, or exceptions listed and justified. Pixel diff recorded (it is a tracked number, not a pass threshold, because native and browser text rendering differ). Accessibility tree matches the committed expectation and contains every control the reference has.
5. *Human check.* Offscreen renders flatten blur, so glass and motion are judged from real screenshots in the milestone parity report. The owner gives the verdict.

Deliberate differences from the web client are allowed where the platform has a better native form (menu bar, system text entry, tvOS focus, safe areas). Each one is listed as an exception in the PR, not left as an unexplained diff.

**Proving ground and gate.** macOS is built first (M1). P06-044 assembles the parity report: every screen and state, real app screenshot beside web reference, with diff figures. The owner's verdict on that report gates UI work on iOS, tvOS and Linux (P06-047, P06-053, P06-059 depend on P06-044). Engine, input and packaging work on those platforms is not gated.

**Fallback (documented only, no tickets).** If the macOS native result fails the owner verdict after one round of listed fixes, the fallback is a hybrid: the app chrome (library, account, HUD) is a web UI built from the Quasar web client's styles and components, hosted in the platform webview (WKWebView, WebKitGTK, Android WebView) and fed by a JSON projection of `FfiPlayer` state; video, input and presentation stay native, and tvOS stays SwiftUI because it has no webview. It trades platform-native feel and a webview dependency for resemblance by construction. Adopting it would mean re-planning the M1 to M3 UI tickets; the core, tokens, fixtures and reference captures carry over unchanged.

Options not chosen: a single cross-platform toolkit (Flutter, Compose Multiplatform, React Native, Slint). None covers both tvOS and Linux with first-party support, and the earlier research rejected them as the foundation (`docs/research/native-client-architecture-options.md` lines 144 to 162).

### 4.7 Design-token pipeline

Source of truth: `web/src/styles/tokens.css` in the Quasar repository at the SHA recorded in `design/quasar-web.pin` (v3 "palette pass": oklch surfaces and text, single-hue violet accent, IBM Plex Sans and Mono, Michroma wordmark, 4 px spacing scale, radii 4/8/12, layout rhythm). The same pin drives the reference captures, so tokens and references cannot drift apart.

Pipeline (P06-023): `tokens.css` to `tokens.json` (both themes, aliases resolved) to:
- `PhotonTokens.swift` for macOS, iOS and tvOS;
- `photon-tokens.css` for GTK;
- `PhotonTokens.kt` for Compose, added when Android resumes (P06-068).

Colours convert from oklch to sRGB and Display P3 with the logic in `scripts/dev/oklch-to-srgb.py`. Tests: every `var()` resolves; ten sampled tokens match browser-computed values within 1/255; a drift check fails when generated files are stale. Native code may not contain literal colours or font sizes; a lint check enforces it.

Fonts are bundled with each app (IBM Plex Sans, IBM Plex Mono, Michroma; SIL Open Font License).

Moving the pin is a normal PR: regenerate tokens, re-capture references, and list the screens whose reference changed.

### 4.8 Packaging, signing, distribution

| Platform | Channel | Signing | GStreamer linking and licence | Ticket |
|---|---|---|---|---|
| macOS | Notarised DMG now; TestFlight build added in M4 | Developer ID for the DMG; Apple Distribution with App Sandbox for TestFlight | Dynamic dylibs staged in `Contents/Frameworks`; SBOM and compliance scripts exist | P06-080, P06-100 |
| iOS/iPadOS | TestFlight | Apple Distribution | Static; relinkable objects, sources and notices per release | P06-081 |
| tvOS | TestFlight | Apple Distribution | Same as iOS | P06-081 |
| Linux | Flatpak bundle and self-hosted repository if the spike passes; otherwise AppImage | Detached signature and checksums | Dynamic; GNOME runtime GStreamer plus NVIDIA GL extension and VA drivers, or bundled plugins in the AppImage | P06-092, P06-063 |
| Android (deferred) | Play Store internal track | Local keystore, not in the repository | One shared library, so dynamic; notices screen; 16 KB pages | P06-072 |

**macOS recommendation.** Keep the notarised DMG as the working macOS channel through phase 1, and add TestFlight as a separate M4 ticket. Reason: `scripts/release/package-macos.sh` and `SIGNING.md` already produce the DMG, while TestFlight on macOS requires App Sandbox and Apple Distribution signing, which the current build has never run under. Under the sandbox, GStreamer plugin loading from the bundle, raw mouse capture and controller access all need checking (P06-100). If the sandbox costs a MUST feature, the DMG remains the macOS channel and the ticket records why.

**Linux packaging spike (P06-092).** Flatpak on the GNOME runtime, with hardware decode inside the sandbox: NVIDIA through `org.freedesktop.Platform.GL.nvidia` (which must match the host driver version) and VA-API through the runtime's drivers. Also PipeWire audio, gamepad device access and pointer constraints. If any of those fail, AppImage with bundled GStreamer is the fallback. Flathub submission is not planned (the reset spec records that its policy excludes this project).

All builds are local: this Mac for Apple platforms, the gpu-test for Linux. GitHub Actions stays disabled. No ticket plans paid CI.

### 4.9 WebTransport and PyroWave: phase 2

Decision: not in phase 1.
- In 0.6 WebTransport is experimental and opt-in; WebRTC is the default and the fallback floor for every session ([F] §0, §2.5).
- The contract is still moving: amendments 54 to 69 landed in this cycle and the open 0.6.0 issues are mostly WebTransport tuning ([F] §0).
- The default flips in 0.6.1 (#1218) and mid-session PyroWave switching is 0.6.1 ([F] §0). Building against the settled contract avoids doing it twice.
- A WebRTC-only client loses nothing but the lowest-latency path ([D] §3 item 5).
- PyroWave is the largest unit: a compute-shader decoder per GPU API on top of WebTransport, LAN only ([F] §2.6, §3 item 5).

Phase 1 obligations: never claim `webtransport`, `webcodecs` or `webgpu` in the probe; never send `transport` or `pyrowave` at launch; ignore the `pyrowave` profile block; hide the "Ultra-low latency" option (C8, P06-015, P06-031).

Phase 2 starts with a spike (P06-084) after P06-082. The six P2 tickets are coarse and are re-planned then.

---

## 5. UX

The web client defines what each screen contains and how it behaves. Each platform renders it with native views.

### 5.1 Screens mapped to web routes

| Photon screen | Web reference (route and source) | Notes |
|---|---|---|
| Connect | none (web is same-origin) | Photon-only. Server URL, certificate trust and pin, HTTPS-required and update-required states. Uses the `login-v3` look. |
| Sign in / Register | `/login`, `/register` (`LoginPage.tsx`, `RegisterPage.tsx`) | Sends `device_key`. |
| Home | `/app` (`AppHomeNext.tsx`, `pages/app/home/*`) | Hero, featured rail, Favourites, Jump back in, grid, detail band. |
| Library | `/app/library` | Sort, genre filter, letter index above 60 apps, fuzzy search. |
| Game | `/app/game/:id` (`GamePage.tsx`) | Stream settings summary, Change, Play, related titles. |
| Launch options | panel (`launchOptions.ts`, `launchOptionRules.ts`) | Codec, then fps, then resolution from one profiles response. PyroWave hidden. |
| Loader | `SessionLoader.tsx`, `loaderPhases.ts`, `capacityRetry.ts`; `loading-v3.html` | Held until the game is on screen; audio muted until reveal. |
| Session | `/app/session/:id` | Native video and input with the HUD above. |
| HUD | `pages/app/hud/*`; `docs/design/hud-v3-reference.html` | Tabs in order: Games, Input, Stats, Display. Bar items, presets, dock edge, auto-hide. |
| Session cards | `sessionFailure.ts`, `sessionSummary.ts` | Reconnecting, taken over, access revoked, game exited, host lost, summary. |
| Account | `/app/account/{profile,devices,overlay,streaming,appearance,sessions}` | Storage pages omitted. |
| Component gallery (harness only) | `/styleguide` | Used to check the component kit. |

Not present: `/admin/*`, `/setup`, `/app/storage`.

Each row is one or more reference captures (P06-093) and one native scene (P06-094). The macOS tickets P06-028 to P06-036 list the states per screen; other platforms use the same state lists.

### 5.2 HUD

Same model as the web client ([W] §1):
- Rest pill and open shelf. Dock top, bottom, left or right. Presets full, minimal, metrics, custom. Auto-hide `on_capture`, `always_visible`, `never_visible`. Preferences sync through `/v1/me/ui-preferences`.
- Summon: Ctrl+Alt+Shift+Q on keyboards (also releases capture). Controller: guide chord. Touch: three-finger tap. tvOS: Play/Pause.
- Esc releases capture and never ends the session. End Session is an explicit control (and Cmd-. on macOS, shipped in #235).
- Games pane swaps the app with `POST /v1/sessions/{id}/swap`. Stats come from core telemetry. Display pane writes `PATCH /v1/sessions/{id}/display` and sets the local scaling mode.
- Controls that must always be in the accessibility tree: exit, capture toggle, fullscreen toggle (desktop), microphone toggle, chevron. Their absence was the fourth rejection.
- Glass is the platform's blur over live video on Apple platforms and the opaque glass token on Linux.

### 5.3 iOS and iPadOS

- Layouts follow the web client's small-screen reference: bottom tab bar (`--tabbar-h` 56 px) and 44 pt minimum targets. Reference viewports 390x844, 844x390 and 1180x820.
- Orientation: free in the library; landscape in session on phones; any on iPad.
- Safe areas are handled natively; the web reference has none ([W] §4), so notch and home-indicator padding are listed exceptions.
- In session: status bar and home indicator hidden; screen kept awake.
- Input default is the gesture layer. The virtual gamepad and direct-touch mode are toggles in the HUD Input pane, which also shows the gesture legend.
- Background: return within 120 s re-attaches; later shows the ended card.
- Microphone permission is asked when the user first enables the microphone, not at launch.
- iPadOS: pointer and hardware keyboard give the desktop input model; Stage Manager resizing works.

### 5.4 tvOS focus model

Screens: Connect and sign-in, Home (hero, shelves, grid), Game with launch options, Loader, Session overlay (Games, Stats, Display), Settings (devices, overlay preferences, sign out). Reference viewport 1920x1080.

- Outside a session the focus engine owns navigation. Shelves are horizontal focus groups; the grid is one group; focus memory is kept per shelf. Focused tiles use the accent ring token as well as the system lift.
- Menu/Back goes up one level; at the root it leaves the app.
- In a session: Siri Remote touch surface is relative pointer motion, click is left button, Play/Pause toggles the overlay, Menu/Back opens the overlay on first press and offers End Session; it never ends a session directly. Controllers go to the game except the guide chord.
- Text entry uses the system keyboard, including the iPhone remote keyboard.
- Android TV (deferred) follows the same focus rules in Compose.

### 5.5 Linux

- GTK4/libadwaita window with the same screens and the same state lists as macOS. Header bar and window controls are native; they are listed exceptions against the web top bar.
- Keyboard and controller navigation follow the web roving-focus order.
- Wayland first. Fullscreen and launch-fullscreen preference as on macOS.

### 5.6 Platform-specific enhancements

| Platform | Enhancement | Phase |
|---|---|---|
| macOS | Menu bar commands; native fullscreen; raw mouse; Keychain; display sleep assertion; Game Mode | 1 |
| iOS/iPadOS | `GCController`, `GCKeyboard`, `GCMouse` with pointer lock; light haptics on virtual gamepad and UI; Stage Manager; external display | 1 |
| tvOS | Focus engine; Game Mode and display matching (#268); top-shelf content later | 1 (top shelf 2) |
| Linux | Wayland relative pointer and shortcut inhibitor; PipeWire | 1 |
| Android | Pointer capture; low-latency decoder keys; display-mode switch; Android TV launcher; Keystore | D |
| All | Picture in Picture | 2 |

---

## 6. Verification strategy

### 6.1 Layers

| Layer | Tool | Where | Covers |
|---|---|---|---|
| Policy | `core/tests/player_policy.rs`, fake engine, transcript fixtures | Local | State machine, retries, 0.6 vocabulary |
| Wire | `fixtures/quasar-wire` for 7b61258 and ab2f4ac, `check-wire-fixtures.sh`, `check-protocol-contracts.sh` | Local | REST models, signaling frames, input goldens |
| UI reference | `scripts/design/capture-reference` (Playwright, mocked API) | Local, headless | Web PNG and element boxes per screen and state |
| UI native | Preview harness per platform plus `scripts/design/parity-diff` | Local, gpu-test | Native PNG, accessibility tree, diff against reference |
| Shell | `check-apple-shells.sh` (run serially; concurrent runs clash on the build cache), Linux cargo tests | Local, gpu-test | Typecheck, bindings drift, lint |
| Live | `quasar-harness trace` (supervisor and worker, crash-safe cleanup) | This Mac or gpu-test against `https://qdev.example.com` | Real sessions, numbers |
| Device | Manual end-to-end checklist | Physical devices | Certification |

### 6.2 Snapshot harness per platform

| Surface | Harness | Output |
|---|---|---|
| Web reference | `scripts/design/capture-reference` (P06-093); viewports 1600x900, 1180x820, 390x844, 844x390, 1920x1080 | `design/reference/<screen>/<state>@<viewport>.png` and `.json` |
| macOS SwiftUI | `scripts/dev/ui-preview.sh` (P06-094), extending `HudPreview`; in-process render, no screen needed | PNG and accessibility tree with frames |
| iOS/iPadOS SwiftUI | Same scenes on the iOS simulator (P06-047) | PNG and accessibility tree |
| tvOS SwiftUI | Same harness on the tvOS simulator (P06-053) | PNG and accessibility tree |
| Linux GTK4 | Preview mode under headless weston on the gpu-test with AT-SPI dump (P06-098) | PNG and accessibility tree |
| Android Compose (deferred) | JVM screenshot tests (P06-068) | PNG and semantics tree |

Rules for every UI ticket:
1. The PR names the states it changes and attaches the native PNG beside the web reference PNG for each, with the diff figure.
2. Element offsets are within 4 pt or listed as exceptions.
3. The expected accessibility tree is committed; a mismatch fails the harness.
4. The reviewer lane reads the images. "Compiles" is not a visual result.
5. Glass and motion are judged from real screenshots in the milestone parity report.
6. Milestone exits include an owner visual verdict.

### 6.3 Live runs

- Server: `https://qdev.example.com` only. lab-host and aux-infra are off-limits. Agents make no ssh, container or network changes on any rig.
- Every run stops its sessions and re-reads `GET /v1/sessions` to confirm none survive.
- Credentials: through the existing dev-login flow (`scripts/dev/rig-dev-login.sh`, 0600 env file). Any hand-off to the owner names host, port and where credentials live.
- Impairment is applied on the client machine only (P06-076).
- After each fix, rerun the whole end-to-end checklist, not only the fixed step (memory: current-focus).
- A known bug found during a run is fixed and the run repeated.

### 6.4 Performance budgets

| Metric | Budget | Basis |
|---|---|---|
| Full-frame CPU copies, decode to present | 0 on every platform | Measured 0 on macOS (ADR-0002) |
| First frame from track attach | at most 150 ms desktop, 300 ms iOS and tvOS | Measured 68 to 84 ms macOS; others proposed |
| Decode time p50 / p95 | at most 3 ms / 6 ms | Measured 1.4 / 2.0 ms macOS; HEVC 0.88 ms with patch |
| Video jitter buffer | default 100 ms, floor 50, cap 150, adaptive | `docs/session-trace/thresholds.json` via [W] §2 |
| Audio lead | at most 60 ms p50, zero underruns in 10 min | Proposed; today about 220 ms (#209) |
| Local input latency, OS event to DataChannel send | at most 2 ms p95 | Proposed; measured in core with timestamps |
| Present cadence | interval SD at most 2 ms at 60 Hz; dropped frames at most 0.5% | Proposed; unmeasured today (ADR-0002) |
| Glass-to-glass | no worse than the web client on the same hardware and profile | Reset spec "browser parity is the release floor"; measured in P06-075 |
| Stop | at most 250 ms | Measured 71 to 75 ms |
| HUD summon to first paint | at most 100 ms p95 | Proposed |
| App cold start to interactive library | at most 1 s desktop, 2 s iOS and tvOS | Proposed |
| Library scroll, 1,500 tiles | p5 at least 55 fps | Proposed |
| Lifecycle | 100 live attach/stop cycles, no leaked session; 1,000 fake sequences, no deadlock | Reset spec; ADR-0002 measured 100/100 |
| Network floor | sustains 80 ms RTT, 20 ms jitter, 2% loss | Reset spec; unexercised |

Android budgets (decoder-queue-to-render p50 12 ms, p95 25 ms) are in 4.3 and apply when project D starts.

### 6.5 Definition of done per platform

A phase 1 platform is done when all of these hold:
1. Every MUST row of section 3 works against qdev, shown by the end-to-end checklist (P06-044, 057, 058, 064).
2. Every SHOULD row works or has a ticket and an owner-accepted deferral.
3. Budgets in 6.4 are met on physical hardware with hardware decode, with an evidence file.
4. The parity report (native beside web reference, diff figures, accessibility trees) has an owner verdict of accept.
5. The distribution build for that platform is produced locally from one script.
6. No Critical or High review finding is open.

Platform specifics: macOS adds the notarised DMG and the TestFlight build. iOS and tvOS add an on-device run and a TestFlight build with the LGPL artefacts. Linux adds the gpu-test run under Wayland from the packaged build with no software decode.

---

## 7. Phasing and milestones

| Order | Milestone | Content | Exit criteria |
|---|---|---|---|
| 1 | M0 Foundations | 0.6 compatibility in the core; iOS link spike; Linux packaging spike; LICENSE; spec committed and old issues closed; ADRs | P06-021 conformance run passes against qdev; ADR-0003 and ADR-0004 merged |
| 2 | M1 macOS reference | Tokens, reference capture, snapshot harness, component kit, shared state, account actions in core, every screen in SwiftUI, native presenter and input policy | See below |
| 3a | M2 iOS, iPadOS, tvOS | iOS engine and shell, touch, virtual gamepad, tvOS parity | On-device end-to-end on iPhone, iPad and Apple TV; parity reports accepted |
| 3b | M3 Linux | GTK4 parity, present path, input, audio, package | End-to-end on the gpu-test from the packaged build; parity report accepted |
| 4 | M4 Certification and distribution | Budgets, audio lead, torture, accessibility, TestFlight builds with LGPL compliance, 0.6.0 re-verification | Every phase 1 platform meets 6.5; 0.6.0 tag re-verified or recorded as still untagged |
| 5 | P2 WebTransport, PyroWave | Second transport, then codec | Re-planned after 0.6.1 |
| 6 | D Android (deferred) | Engine, shell, Compose UI, Android TV, Play Store | Starts when hardware exists |

**M1 exit criteria.**
1. Every screen in 5.1 and every HUD state in 5.2 exists in SwiftUI on macOS, built from generated tokens and the shared component kit.
2. The parity report (P06-044) covers each of them: real screenshot beside web reference, pixel-diff figure, element offsets within 4 pt or listed exceptions, accessibility tree matching the committed expectation.
3. The macOS end-to-end checklist passes against qdev: connect, sign in, browse, launch, play with keyboard, mouse and controller, HUD, swap, reconnect, stop; no session survives.
4. FullFrameCpuCopies stays 0 with the HUD visible; HUD summon is at most 100 ms p95; library scroll p5 is at least 55 fps with 1,500 tiles.
5. The owner records a visual verdict of accept, or accept with listed fixes that are then closed. A reject triggers the fallback in 4.6.

Why this order:
- M0 first because the compatibility fixes are shared, small and unblock every live run.
- macOS first for UI because it has the only user-confirmed engine and an existing SwiftUI shell and preview harness. Its screens, kit, tokens and fixtures are reused by iOS and tvOS directly and are the worked examples for Linux.
- The M1 verdict gates only UI work elsewhere. In M2 and M3, engine, input, present-path and packaging tickets (P06-045, 046, 048 to 050, 055, 060 to 062) can start as soon as M0 is done.
- M2 and M3 run in parallel after the verdict. They share only the core.

**Parallel lanes under the 5-agent cap.** One agent per ticket; a reviewer agent counts toward the cap.

| Milestone | Lane 1 | Lane 2 | Lane 3 | Lane 4 | Lane 5 |
|---|---|---|---|---|---|
| M0 | Core compat: 008 first, then 009, 010, 015, 016 | Core signaling: 011 to 014, 017 to 020 | Spikes: 005, 092 | Chores: 090, 091, 007 | Reviewer |
| M1 | Design tooling: 023, 093, 094, 095 | Core: 097, 039, 040 | macOS native: 096, 037, 038, 042 | Screens: 028 to 036, 041 | Reviewer; ungated M2/M3 engine work when idle |
| M2 + M3 | iOS: 045 to 052 | tvOS: 053 to 056 | Linux UI: 098, 059, 099 | Linux platform: 060 to 063 | Reviewer |
| M4 | Media quality: 074, 075, 078 | Verification: 076, 077, 079 | Distribution: 080, 100, 081 | Re-verification and docs: 082, 083 | Reviewer |

Constraints on parallel work: the pin bump (P06-008) merges before other compatibility tickets branch; Apple shell gates run serially; only one lane at a time runs live sessions against qdev; screen tickets in M1 start only after the kit (P06-095) lands.

Size: 136.5 agent-days for phase 1 (M0 24, M1 47, M2 28, M3 16.5, M4 21). The pace is set by review and the owner verdicts, not by agent capacity.

---

## 8. Risks and open questions

"Owner" means the human owner. No owner decision blocks the start of work. The remaining owner items are verdicts and actions, listed first.

| # | Risk or question | Impact | Owner | Resolve by |
|---|---|---|---|---|
| R1 | Native UI may again fail to resemble the web client. The parity loop reduces this but glass, motion and overall feel still need a human. | M1 rework, or the fallback in 4.6 | Owner verdict on the P06-044 report | M1 exit |
| R2 | Owner actions needed for TestFlight: App Store Connect app records and bundle IDs for macOS, iOS and tvOS, and the distribution certificate on this Mac | Blocks P06-081 and P06-100 | Owner | Start of M4 |
| R3a | `Session.kind` is required in ab2f4ac, so a pre-0.6 (0.5.x) server's session response fails to decode. qdev must run integration/0.6, or the core must default `kind` | Launch fails against 0.5.x servers | P06-009 / ACC-35 decides: tolerate a missing `kind` or declare a 0.6 minimum server | Before P06-021 |
| R3 | Audio lead of about 220 ms has an owed A/B that needs the owner's ears | Lip sync on every platform | Owner runs the A/B; fix in P06-074 | M4 |
| R4 | tvOS HEVC fix and #268 are unverified on the device | tvOS 60 fps usability | Owner tests with agent support (P06-055) | Start of M2 |
| R5 | qdev availability. It is the only permitted server and has been offline during past test windows. | All live verification | Owner | Each milestone exit |
| R6 | No host-to-client rumble, clipboard, pen or HDR in any contract | Features users may expect from a native client | Owner (Quasar protocol amendment) | Not phase 1; before P2 planning |
| R7 | Android has no hardware | Android stays deferred | Owner | When hardware exists |
| R8 | 0.6.0 is untagged and the contract is moving; the web reference can also change | Rework after tag; re-capture references | P06-082 (standing approval covers the re-pin) | When the tag exists; at latest M4 exit |
| R9 | Native and browser rendering differ (text rasterisation, blur), so the pixel-diff figure cannot be a hard threshold | False confidence or false alarms | P06-094 records baselines; element offsets and the accessibility tree are the hard checks | M1, first week |
| R10 | Three UI codebases in phase 1 (SwiftUI, tvOS layouts, GTK4), four with Compose. A web UI change means a change in each. | Maintenance cost and drift | Pin moves re-capture references and list changed screens (4.7) | Ongoing |
| R11 | Mapping accessibility elements to web elements needs a per-screen mapping file, which agents write themselves | A wrong mapping can pass a wrong layout | Reviewer lane checks side-by-side images; owner sees them in the report | Each UI PR |
| R12 | iOS static GStreamer: link, binary size, objc2 and IOSurface assumptions | iOS engine | Spike P06-005 | End of M0 |
| R13 | LGPL relinkable-object route may be impractical with Xcode and Swift (object archive size, link reproducibility) | Falls back to building a dynamic GStreamer framework | P06-081 decides and records | M4 |
| R14 | Flatpak hardware decode: the NVIDIA GL extension must match the host driver; VA needs AMD or Intel hardware the gpu-test may not have | Linux package format; VA path untested | Spike P06-092; AppImage fallback | End of M0 |
| R15 | macOS App Sandbox may break raw mouse capture, plugin loading or controller access | macOS stays on the DMG channel | P06-100 | M4 |
| R16 | Linux has no backdrop blur of the video under the HUD | Linux HUD glass differs from the reference | Listed exception; opaque glass token | M3 |
| R17 | AV1 on Apple depends on the patched plugin; stock `vtdec` crashes on AV1 (ADR-0002) | Crash if a stock plugin ships | P06-045 asserts the patched plugin at init | M2 |
| R18 | Apple toolchain changes; the Xcode 27 linker issue already hit (#269) | Build breaks | Agent lane, as found | Ongoing |

**Open owner decisions.** None that block work. The owner still gives: the M1 visual verdict (R1) and the later per-platform verdicts; the TestFlight account actions (R2); the audio A/B (R3); the tvOS device test (R4). No ticket carries an `owner-decision` label.

**Superseded GitHub issues.** Titles are from [I] §6 and docs/STATUS.md and were confirmed against GitHub by P06-091 on 2026-11-14.

| Issue | Status | Replacement |
|---|---|---|
| #52 architecture reset epic | Superseded by this spec | This document (P06-091) |
| #58 NCR-06 libwebrtc comparator | Superseded: comparator retired (#219), ADR-0002 | none |
| #59 NCR-07 engine selection | Done provisionally by ADR-0002; finalised by P06-075 | P06-075 |
| #60 NCR-08 Linux proof | Superseded | P06-059 to P06-064, P06-098, P06-099 |
| #61 sign-in, #62 library, #63 launch, #64 session preservation | Core halves delivered (STATUS.md §1); UI halves superseded | P06-028 to P06-036 |
| #65 fullscreen and input, #66 audio and microphone settings | Superseded (#65 was already closed) | P06-038, P06-040, P06-034, P06-074 |
| #67 NCR-15 compatibility, health and private diagnostics | Already closed before this spec; no action | none |
| #68 accessibility certification | Superseded | P06-079 |
| #69 streaming certification | Superseded | P06-075, P06-076, P06-077 |
| #70 signed distribution | Superseded | P06-080, P06-100, P06-081, P06-063 |

Open issues folded in: #279 and #278 (P06-008), #277 (P06-009), #274 (P06-011), #275 (P06-012, P06-013), #271 and #272 (P06-016), #276 (P06-018), #214 (P06-040), #224 (P06-042), #222 (P06-062), #209 and #225 (P06-074), #116 (P06-045 for iOS, P06-055 for tvOS; macOS already patched). Not planned here and left open: #273 (signaling doc amendment 27, a quasar-protocol change), #226 video observability, #175 library tile, #185 rig-dev-login pin bug.

---

## 9. Ticket breakdown

Estimates are agent-days. One agent per ticket. Every ticket follows the repository convention: branch, PR, separate-lane review, Critical and High findings fixed before merge. IDs match `photon-0.6-tickets.json`. IDs from revision 1 are kept for surviving tickets; P06-090 onward are new; removed IDs (001, 002, 006, 022, 024 to 027, 043) are not reused. Ticket labels are limited to core, protocol, media, input, ui, macos, linux, ios, android, tvos.

### M0 Foundations: 0.6 compatibility and spikes

Make the existing Rust core correct against Quasar 0.6 (protocol ab2f4ac), run the iOS link and Linux packaging spikes, add the licence, and commit this spec. Exit: harness conformance run passes against qdev; ADRs merged. Tickets: 19. Estimate: 24 agent-days.

#### P06-005 Spike: GStreamer static link and first frame on iOS

- Epic: M0 | Labels: ios, media, core | Type: spike | Estimate: 2 d | Depends on: none

Run step 2 of docs/research/ios-media-engine-feasibility-2026-09-03.md. Reuse the tvOS path (GStreamer 1.28.6 xcframework, static plugin registration, patched applemedia) for the iOS slices and show one decoded frame on a CAMetalLayer on a physical iPhone or iPad.

Acceptance criteria:

- [ ] build-ios-core.sh links the core with the gstreamer feature for iOS device and simulator slices
- [ ] A qdev session shows video on a physical iOS device with FullFrameCpuCopies = 0
- [ ] App binary size and the list of registered plugins are recorded
- [ ] The verdict confirms or rejects the objc2, IOSurface and CVMetalTextureCache assumptions marked unverified in the feasibility doc

#### P06-007 ADR: native UI per platform, iOS engine, Linux package format

- Epic: M0 | Labels: core | Type: chore | Estimate: 0.5 d | Depends on: P06-005, P06-092

Record the owner's UI decision as ADR-0003: native platform views (SwiftUI on Apple platforms, GTK4/libadwaita on Linux, Jetpack Compose on Android), with the Quasar web client as the visual and behavioural reference and the hybrid webview approach as a documented fallback. Record the iOS engine and Linux package outcomes of the spikes as ADR-0004. This supersedes the UI ownership lines of the reset spec only where they differ.

Acceptance criteria:

- [ ] ADR-0003 states the decision, the parity verification loop and the fallback condition (macOS native result fails the M1 owner verdict)
- [ ] ADR-0004 quotes the iOS link spike and Linux Flatpak spike numbers and names the Linux package format
- [ ] docs/spec/native-client-architecture-reset.md links to both ADRs

#### P06-008 Bump quasar-protocol pin to ab2f4ac and regenerate control models

- Epic: M0 | Labels: protocol, core | Type: chore | Estimate: 1 d | Depends on: none

Photon's origin/main pins quasar-protocol 7b61258 (amendment 34, commit 6016836); Quasar integration/0.6 pins ab2f4ac (counted from the older 14bc428: 233 commits, 51 operations added, none removed). Move the submodule and protocol.pin, rerun scripts/codegen/gen-api.sh, and fix compile fallout. Folds in issues #279 and #278. The owner has approved this bump and given standing approval for later pin bumps.

Acceptance criteria:

- [ ] protocol.pin, the submodule gitlink and core/src/api/generated.rs all correspond to ab2f4ac; check-protocol-contracts.sh passes
- [ ] cargo test for core and harness passes
- [ ] The PR description lists every changed type that Photon reads

#### P06-009 Generated types tolerate unknown fields and unknown enum values

- Epic: M0 | Labels: protocol, core | Type: bug | Estimate: 1 d | Depends on: P06-008

Issue #277: generated types deny unknown fields, so any additive server change can fail deserialisation. The 0.6 contract adds fields on Session, the launch response and launch profiles. Make every generated response type ignore unknown fields and keep the Unknown(String) enum variant.

Acceptance criteria:

- [ ] No response type in generated.rs carries deny_unknown_fields; a codegen test enforces it
- [ ] A fixture with extra fields on Session, launch response and launch profile deserialises
- [ ] A launch profile with codec pyrowave deserialises to the Unknown variant and is hidden from launch options

#### P06-010 HTTPS-only credentials: distinct 403 outcome and URL policy

- Epic: M0 | Labels: core, protocol | Type: feature | Estimate: 1 d | Depends on: P06-008

Amendment 50: login, register and password change return 403 forbidden over plain HTTP. Make the core treat that as its own sign-in outcome, not as bad credentials, and make the connect flow default to https and offer the control plane's certificate for pinning (GET /v1/tls/certificate.pem) on self-signed installs.

Acceptance criteria:

- [ ] A 403 forbidden on /v1/auth/login maps to a typed HttpsRequired problem with the server message
- [ ] Entering a host without a scheme tries https first
- [ ] A policy test covers 403 on login, register and password
- [ ] Signing in to https://qdev.example.com succeeds in a harness run

#### P06-011 Assert a=fingerprint in every SDP answer

- Epic: M0 | Labels: core, media, protocol | Type: bug | Estimate: 1 d | Depends on: none

Amendments 29, 30 and 43: the host drops the input DataChannel, microphone and RTCP feedback if the answer's a=fingerprint is missing or does not match the DTLS certificate. Issue #274. Check the answer webrtcbin produces for each peer connection before it is sent, and fail loudly if the line is absent or malformed.

Acceptance criteria:

- [ ] Every answer for video and audio contains a=fingerprint:sha-256 with upper-case colon-separated hex in the first m-section of the BUNDLE group; a unit test parses real answers
- [ ] A missing fingerprint produces a typed engine failure, not a silent session
- [ ] In a live qdev run the input DataChannel opens and a ping gets a pong within 2 s of first frame

#### P06-012 Handle repeated offers per peer connection

- Epic: M0 | Labels: core, media, protocol | Type: feature | Estimate: 2 d | Depends on: none

Amendment 27: the host may send more than one offer for the same pc after restart_ice or a takeover. Apply each offer to the existing peer connection in order, let a newer offer supersede an unanswered one, and keep the microphone m-line sendonly in every audio answer. Part of issue #275.

Acceptance criteria:

- [ ] A transcript fixture with two offers on video and two on audio produces exactly one answer per live offer
- [ ] A superseded offer is not answered
- [ ] The microphone transceiver stays sendonly across re-offers; no pipeline rebuild occurs
- [ ] The fake-engine and GStreamer engine both pass the fixture

#### P06-013 Signaling re-attach, restart_ice rules and close-code table

- Epic: M0 | Labels: core, protocol | Type: bug | Estimate: 2 d | Depends on: P06-012

Issue #275. When the signaling socket drops with media intact, mint a new token, reopen the socket, keep both peer connections and do not send restart_ice. Send restart_ice only for ICE disconnected or failed, or a media stall. Treat close codes 4401, 4404 and 4410 as ending in-place re-attach; 4410 is terminal for the session view.

Acceptance criteria:

- [ ] Policy tests cover socket loss with media, ICE failure, and each of 4401, 4404, 4409, 4410 and 4500
- [ ] No restart_ice is sent on a fresh-launch open or on an in-place re-attach
- [ ] Re-attach is bounded: 12 episodes, forgiven after 60 s stable, matching the web client
- [ ] A live qdev run survives a forced socket drop without a video gap longer than 1 s

#### P06-014 Signaling error code and pc; takeover outcomes

- Epic: M0 | Labels: core, protocol | Type: feature | Estimate: 1 d | Depends on: P06-013

Amendments 42 and 54 add an optional code and pc to the signaling error frame. wire.rs keeps only message. Parse both, map taken_over, takeover_abandoned and takeover_rate_limited to typed problems, and never reconnect after taken_over.

Acceptance criteria:

- [ ] SignalingFrame::Error carries code and pc; unknown codes are kept as strings
- [ ] taken_over and close 4410 both end the session with a TakenOver problem and no reconnect attempt
- [ ] takeover_rate_limited backs off and surfaces a message; takeover_abandoned surfaces a codec-unsupported message
- [ ] Wire fixtures cover all three codes

#### P06-015 Launch request and response for 0.6; probe never claims WebTransport

- Epic: M0 | Labels: core, protocol | Type: feature | Estimate: 1 d | Depends on: P06-008, P06-009

Send client_type native on POST /v1/sessions. Never send transport or pyrowave in phase 1. Read transport, transport_reason and transport_options when present and refuse to proceed if the server reports a transport other than webrtc. The device report must not contain webtransport, webcodecs or webgpu keys.

Acceptance criteria:

- [ ] The launch body contains client_type native and no transport or pyrowave key; a golden test pins the body
- [ ] A launch response with transport webtransport yields a typed UnsupportedTransport failure and the session is deleted
- [ ] The capability report golden test shows no webtransport, webcodecs or webgpu keys
- [ ] A live qdev launch reports transport absent or webrtc

#### P06-016 Launch error vocabulary and stop reasons

- Epic: M0 | Labels: core, protocol | Type: feature | Estimate: 2 d | Depends on: P06-008

Map every 0.6 launch failure to a typed outcome with the right retry rule. Folds in #271 (503 host_not_ready is retryable) and #272 (stop_reason). Cover capacity_exhausted with Retry-After, steam_restarting, no_host_available with reason compat_tool_missing (no retry), 409 home_in_use, home_host_unavailable (no retry), and the 45 s wait when the previous session is still closing.

Acceptance criteria:

- [ ] Each listed status and code has a policy test asserting outcome kind, retry or no retry, and the delay used
- [ ] host_not_ready retries with backoff and stops at the launch watchdog
- [ ] stop_reason game_exited returns the player to the library without an error card
- [ ] The outcome carries the server message for display

#### P06-017 426 client_too_old handled on every bearer call

- Epic: M0 | Labels: core, protocol | Type: feature | Estimate: 1 d | Depends on: none

The version gate can fire on any bearer request, not only login. Audit every request path for the X-Quasar-Client-Version header and route any 426 to one UpdateRequired state that carries min_client_version and latest_client_version.

Acceptance criteria:

- [ ] A test iterates every request builder and asserts the header is a valid MAJOR.MINOR.PATCH
- [ ] A 426 from library, launch, session poll, stats and signaling-token each produces the same UpdateRequired state
- [ ] An in-flight session is stopped cleanly when a 426 arrives mid-session

#### P06-018 device_key at login and the 0.6 capability report

- Epic: M0 | Labels: core, protocol | Type: feature | Estimate: 1 d | Depends on: P06-008

Issue #276: send a stable device_key in the login body so tokens are revocable per device. Post the native capability report (report_version 1, client_type native, codecs map, decode, display, input) and re-post it when it is older than 10 minutes before a launch.

Acceptance criteria:

- [ ] The login body includes device_key; the key persists across restarts through the shell's credential vault
- [ ] The report body is <= 8 KB and matches a golden fixture per platform probe
- [ ] A launch with a report older than 10 minutes posts a fresh report first
- [ ] The device appears under Account > Devices on qdev after a harness sign-in

#### P06-019 Stats and trace bodies for 0.6

- Epic: M0 | Labels: core, protocol | Type: feature | Estimate: 1.5 d | Depends on: P06-008

Bring POST /v1/sessions/{id}/stats to the 0.6 shape: client native, running totals for packets_lost, frames_dropped and freeze_count, audio_concealed_samples and audio_concealment_events, and present cadence keys. Post trace clock offsets every 60 s or on a change above 5 ms.

Acceptance criteria:

- [ ] Stats batches are <= 64 samples and <= 32 KB and use running totals; a golden test pins the body
- [ ] Metric names are checked against docs/session-trace/metrics.json at the pinned Quasar SHA
- [ ] trace/clock is posted from the ping/pong offset window
- [ ] qdev accepts the batches with 2xx in a live run

#### P06-020 Wire and transcript fixtures for ab2f4ac

- Epic: M0 | Labels: core, protocol | Type: chore | Estimate: 1.5 d | Depends on: P06-008, P06-012, P06-013, P06-014

Regenerate fixtures/quasar-wire for the new pin with derive-wire-fixtures.py and add transcript fixtures for re-offers, in-place re-attach, takeover and the error codes. Keep the 7b61258 set so the previous protocol release stays tested.

Acceptance criteria:

- [ ] fixtures/quasar-wire/git-ab2f4ac exists and check-wire-fixtures.sh passes for both pins
- [ ] Transcripts exist for re-offer, re-attach without restart_ice, 4410 takeover and each error code
- [ ] The fake engine and the policy suite both consume the new transcripts

#### P06-021 Live 0.6 conformance run against qdev

- Epic: M0 | Labels: core, media, macos | Type: chore | Estimate: 1 d | Depends on: P06-010, P06-011, P06-012, P06-013, P06-014, P06-015, P06-016, P06-017, P06-018, P06-019, P06-020

Run quasar-harness trace with the GStreamer engine on macOS against https://qdev.example.com after the compatibility tickets land. Record the evidence. Include a check that the receive path is unaffected by 1200-byte RTP packets. Every session started is stopped; nothing on the rig is changed.

Acceptance criteria:

- [ ] All trace transitions complete for H.264, HEVC and AV1 rungs that qdev offers
- [ ] Input ping/pong works, microphone send is accepted, stats return 2xx
- [ ] GET /v1/sessions shows no surviving session after the run
- [ ] docs/evidence/quasar-0.6-conformance-<date>.md records server SHA, protocol SHA, numbers and any server-side defects found

#### P06-090 Add the MIT LICENSE file

- Epic: M0 | Labels: core | Type: chore | Estimate: 0.5 d | Depends on: none

Photon is MIT, matching Quasar (owner decision 2026-11-14). The repository has no LICENSE file. Add it, set the licence field in every Cargo.toml and Package.swift, and check that third-party notices under docs/licenses still describe the bundled GStreamer components.

Acceptance criteria:

- [ ] LICENSE at the repository root contains the MIT text with the correct copyright holder
- [ ] Every Cargo.toml has license = "MIT"
- [ ] README states the licence and links docs/licenses for third-party components

#### P06-091 Commit this spec to docs/spec and close superseded NCR issues

- Epic: M0 | Labels: core | Type: chore | Estimate: 0.5 d | Depends on: none

Commit this specification as docs/spec/photon-0.6-client-spec.md and the ticket list beside it. Close or supersede GitHub issues #52 and #58 to #70 using the table in spec section 8, each with a pointer to its replacement ticket. Confirm each issue's title before closing; #65 and #67 were already closed when this was checked.

Acceptance criteria:

- [ ] docs/spec/photon-0.6-client-spec.md and photon-0.6-tickets.json are merged through a PR
- [ ] Each of #52 and #58 to #70 is closed with a comment naming its replacement, or left open with a stated reason
- [ ] docs/spec/native-client-architecture-reset.md carries a note pointing to the new spec
- [ ] CLAUDE.md and AGENTS.md state the phase 1 platform scope, the native UI rule and that Android is deferred

#### P06-092 Spike: Linux Flatpak with GStreamer and hardware decode

- Epic: M0 | Labels: linux, media | Type: spike | Estimate: 2.5 d | Depends on: none

Decide the Linux package format. Build the existing GTK4 shell as a Flatpak on the GNOME runtime and check that GStreamer hardware decode works inside the sandbox: NVIDIA through the org.freedesktop.Platform.GL.nvidia extension (nvh264dec, nvh265dec, nvav1dec) and VA-API through the runtime's VA drivers where an AMD or Intel GPU is available. Check PipeWire audio, gamepad device access and Wayland pointer constraints. If Flatpak fails a criterion, try AppImage with bundled GStreamer. gpu-test only; no rig changes. Time box: 2.5 days.

Acceptance criteria:

- [ ] A Flatpak bundle built on the gpu-test plays a qdev session with hardware decode on NVIDIA; the decoder element name is taken from the pipeline, not assumed
- [ ] Software decode is not used; FullFrameCpuCopies is recorded
- [ ] VA-API decode inside the sandbox is tested on AMD or Intel if such a machine is available, or recorded as untested
- [ ] Audio, gamepads and relative pointer work inside the sandbox; the finish-args needed are listed
- [ ] docs/research/linux-packaging-spike.md gives a go for Flatpak or selects AppImage, with the reason and the bundle size

### M1 macOS reference client (native SwiftUI)

Bring the macOS SwiftUI client to visual and behavioural parity with the Quasar web client using generated tokens, a shared component kit and the parity verification loop. Exit: full player flow on macOS against qdev and an owner visual verdict on the parity report. That verdict gates UI work on every other platform. Tickets: 22. Estimate: 47 agent-days.

#### P06-023 Design-token pipeline from web tokens.css

- Epic: M1 | Labels: ui, macos, tvos, linux | Type: feature | Estimate: 1.5 d | Depends on: none

Generate design tokens from the Quasar web client. Read web/src/styles/tokens.css from the Quasar repository at a SHA recorded in design/quasar-web.pin, resolve aliases for both themes into tokens.json, and generate PhotonTokens.swift for all Apple shells and photon-tokens.css for GTK. A Compose generator is added when Android resumes. Colours convert from oklch to sRGB and Display P3 using the logic in scripts/dev/oklch-to-srgb.py. Native code reads only generated tokens.

Acceptance criteria:

- [ ] scripts/design/gen-tokens produces tokens.json, PhotonTokens.swift and photon-tokens.css from the pinned SHA
- [ ] A test fails if any var() alias in tokens.css does not resolve
- [ ] Ten sampled tokens match the browser's computed sRGB values within 1/255
- [ ] A drift check fails when generated files are stale against the pin
- [ ] A lint check fails on a literal colour or font size in macOS SwiftUI views

#### P06-028 macOS UI: connect and sign-in

- Epic: M1 | Labels: ui, macos | Type: feature | Estimate: 2 d | Depends on: P06-094, P06-093, P06-095, P06-096, P06-010, P06-017

Server URL entry, certificate trust and pin prompt, sign-in, sign-out, registration by invite, and the update-required and HTTPS-required states, in SwiftUI. The web client has no server picker, so the connect step is Photon-specific and follows the login-v3 reference; sign-in and register are compared with /login and /register.

Acceptance criteria:

- [ ] States: empty, connecting, untrusted certificate, bad credentials, HTTPS required, update required, signed in
- [ ] The stored token and device_key round-trip through the Keychain on relaunch
- [ ] Snapshot PNGs for every state named above are attached to the PR beside the web reference PNGs, with the recorded pixel-diff figure per state
- [ ] Mapped elements sit within 4 pt of the reference boxes in position and size at the reference viewport, or each exception is listed and justified in the PR
- [ ] The committed accessibility-tree snapshot matches the rendered tree and contains every control the reference lists

#### P06-029 macOS UI: Home (hero, featured rail, shelves, grid)

- Epic: M1 | Labels: ui, macos | Type: feature | Estimate: 2.5 d | Depends on: P06-094, P06-093, P06-095, P06-096, P06-097

Bring the SwiftUI Home to parity with the web /app route (AppHomeNext.tsx, pages/app/home): hero with artwork-derived colour, featured rail, Favourites and Jump back in shelves, library grid with favourite toggle and inline detail band, and the Steam warm heartbeat while the library is open. The existing SwiftUI library view is reworked on the component kit, not kept as is.

Acceptance criteria:

- [ ] States: loading, empty, populated with highlights, stale, failure, detail band open
- [ ] Favourite toggle and play history go through FfiPlayer actions and update without a reload
- [ ] Arrow keys move focus across rails and grid in the order the web roving focus uses
- [ ] Snapshot PNGs for every state named above are attached to the PR beside the web reference PNGs, with the recorded pixel-diff figure per state
- [ ] Mapped elements sit within 4 pt of the reference boxes in position and size at the reference viewport, or each exception is listed and justified in the PR
- [ ] The committed accessibility-tree snapshot matches the rendered tree and contains every control the reference lists

#### P06-030 macOS UI: Library with sort, filter, letter index and search

- Epic: M1 | Labels: ui, macos | Type: feature | Estimate: 2 d | Depends on: P06-029

Library screen matching /app/library: sort (A-Z, recent, most played, added), genre filter, letter index above 60 apps, fuzzy search in the top bar, and a lazy grid sized for 1,500 or more titles. Artwork uses sized copies (w=96, 320, 480, 560). Sorting and fuzzy matching live in the core so every platform orders results identically.

Acceptance criteria:

- [ ] States: 12 apps, 1,500 apps, filtered, search with no results
- [ ] Scroll p5 frame rate is >= 55 fps with 1,500 tiles
- [ ] Search results for ten recorded queries match the web client's order
- [ ] Artwork requests use the sized variant matched to tile size
- [ ] Snapshot PNGs for every state named above are attached to the PR beside the web reference PNGs, with the recorded pixel-diff figure per state
- [ ] Mapped elements sit within 4 pt of the reference boxes in position and size at the reference viewport, or each exception is listed and justified in the PR
- [ ] The committed accessibility-tree snapshot matches the rendered tree and contains every control the reference lists

#### P06-031 macOS UI: Game page and launch options cascade

- Epic: M1 | Labels: ui, macos | Type: feature | Estimate: 2.5 d | Depends on: P06-029, P06-015

Game detail screen matching /app/game/:id and the launch options panel. The cascade (codec, then fps, then resolution) is built from one GET /v1/me/profiles?app_id= response with eligible, risky and ineligible marks and reasons, using the core projection. The default profile preference is read and written. The PyroWave option is hidden in phase 1.

Acceptance criteria:

- [ ] States: default summary line, panel open, risky option selected, ineligible option with reason
- [ ] The codec list contains only codecs the device report marks true
- [ ] The chosen options reach the launch body exactly; a core golden test pins it
- [ ] Snapshot PNGs for every state named above are attached to the PR beside the web reference PNGs, with the recorded pixel-diff figure per state
- [ ] Mapped elements sit within 4 pt of the reference boxes in position and size at the reference viewport, or each exception is listed and justified in the PR
- [ ] The committed accessibility-tree snapshot matches the rendered tree and contains every control the reference lists

#### P06-032 macOS UI: launch loader, failure cards and capacity retry

- Epic: M1 | Labels: ui, macos | Type: feature | Estimate: 2 d | Depends on: P06-031, P06-016

Launch loader matching SessionLoader.tsx and loading-v3: phases, the hold until the game is on screen (app.launch_state, 90 s reveal cap) with audio muted until reveal, capacity retry countdown, stall detection, and one card per failure kind from the 0.6 vocabulary.

Acceptance criteria:

- [ ] States: each loader phase, capacity countdown, each failure card, reveal handoff
- [ ] Audio stays muted until reveal in a live run
- [ ] Cancel during any phase stops the session; no session survives on the server
- [ ] Snapshot PNGs for every state named above are attached to the PR beside the web reference PNGs, with the recorded pixel-diff figure per state
- [ ] Mapped elements sit within 4 pt of the reference boxes in position and size at the reference viewport, or each exception is listed and justified in the PR
- [ ] The committed accessibility-tree snapshot matches the rendered tree and contains every control the reference lists

#### P06-033 macOS UI: HUD bar, shelf, docking, auto-hide and Games pane

- Epic: M1 | Labels: ui, macos | Type: feature | Estimate: 3 d | Depends on: P06-094, P06-093, P06-095, P06-096, P06-097

Bring the SwiftUI SessionShelf to parity with pages/app/hud and docs/design/hud-v3-reference.html: rest pill and open shelf, dock top, bottom, left or right, bar items and presets, auto-hide modes, summon chord, tab stepping in the order Games, Input, Stats, Display, preferences synced through /v1/me/ui-preferences, and the Games pane with app swap. Glass uses a native visual-effect view over the Metal layer.

Acceptance criteria:

- [ ] States: rest pill and open shelf at each dock edge; presets full, minimal and metrics; Games pane with a PLAYING tile
- [ ] Summon by Ctrl+Alt+Shift+Q and by controller chord opens the HUD within 100 ms p95
- [ ] Swap from the Games pane switches the app without ending the session
- [ ] Exit, capture, fullscreen, microphone and chevron controls are present in the accessibility tree
- [ ] With the HUD visible in a live run FullFrameCpuCopies stays 0; a real screenshot over live video is attached for the glass
- [ ] Snapshot PNGs for every state named above are attached to the PR beside the web reference PNGs, with the recorded pixel-diff figure per state
- [ ] Mapped elements sit within 4 pt of the reference boxes in position and size at the reference viewport, or each exception is listed and justified in the PR
- [ ] The committed accessibility-tree snapshot matches the rendered tree and contains every control the reference lists

#### P06-034 macOS UI: HUD Input, Stats and Display panes

- Epic: M1 | Labels: ui, macos | Type: feature | Estimate: 3 d | Depends on: P06-033, P06-019

Input pane (capture state, gamepad list, input legend), Stats pane (simple and detailed levels, signal glyph, display-rate warning) fed by core telemetry at 1 Hz, and Display pane (scaling mode, sharpen, stream and render resolution, interface size) using the core display action.

Acceptance criteria:

- [ ] States: each pane, each stats level, display-rate warning shown
- [ ] Stats values come from core telemetry; none are computed in Swift
- [ ] A stream-resolution change is applied through the core and reflected after the server accepts it
- [ ] Snapshot PNGs for every state named above are attached to the PR beside the web reference PNGs, with the recorded pixel-diff figure per state
- [ ] Mapped elements sit within 4 pt of the reference boxes in position and size at the reference viewport, or each exception is listed and justified in the PR
- [ ] The committed accessibility-tree snapshot matches the rendered tree and contains every control the reference lists

#### P06-035 macOS UI: Account screens

- Epic: M1 | Labels: ui, macos | Type: feature | Estimate: 3 d | Depends on: P06-094, P06-093, P06-095, P06-096, P06-097

Account area matching /app/account: profile and password change, devices (list, rename, revoke), in-session overlay preferences, streaming and input preferences, appearance (theme, UI scale), and session history with resume and end. Storage pages are out of scope. On macOS this opens as an in-window section, also reachable from the Settings menu item.

Acceptance criteria:

- [ ] States: each page, device revoke confirmation, password error, light theme
- [ ] Each write uses a typed core action and shows the server error on failure
- [ ] Password change over a non-HTTPS connection shows the HTTPS-required message
- [ ] Snapshot PNGs for every state named above are attached to the PR beside the web reference PNGs, with the recorded pixel-diff figure per state
- [ ] Mapped elements sit within 4 pt of the reference boxes in position and size at the reference viewport, or each exception is listed and justified in the PR
- [ ] The committed accessibility-tree snapshot matches the rendered tree and contains every control the reference lists

#### P06-036 macOS UI: reconnect, takeover and end-of-session summary

- Epic: M1 | Labels: ui, macos | Type: feature | Estimate: 1.5 d | Depends on: P06-033, P06-014, P06-013

In-session overlays for reconnecting with countdown, taken over elsewhere, access revoked, game exited and host lost, plus the end-of-session summary. Each maps to a core phase or problem; none decides policy.

Acceptance criteria:

- [ ] States: reconnecting, taken over, host lost, game exited, summary
- [ ] Taken over offers no reconnect action
- [ ] Snapshot PNGs for every state named above are attached to the PR beside the web reference PNGs, with the recorded pixel-diff figure per state
- [ ] Mapped elements sit within 4 pt of the reference boxes in position and size at the reference viewport, or each exception is listed and justified in the PR
- [ ] The committed accessibility-tree snapshot matches the rendered tree and contains every control the reference lists

#### P06-037 macOS presenter: scaling modes and sharpen

- Epic: M1 | Labels: macos, media | Type: feature | Estimate: 2 d | Depends on: none

Implement contain, cover, stretch and integer scaling and the sharpen-when-upscaled option in the Metal presenter (core/src/media_shared/metal_render.rs). The drawable keeps the layer backing size. The choice is driven by a core setting so every platform presenter can share it.

Acceptance criteria:

- [ ] Each mode has a unit test on the computed viewport for three aspect ratios
- [ ] Integer mode never produces a fractional scale
- [ ] FullFrameCpuCopies stays 0 in every mode in a live run
- [ ] A screenshot per mode from a live or synthetic frame is attached

#### P06-038 macOS native surface: menu bar, fullscreen, wake lock, launch-fullscreen

- Epic: M1 | Labels: macos | Type: feature | Estimate: 1.5 d | Depends on: none

Keep the platform pieces native: menu commands (End Session Cmd-., Toggle HUD, Full Screen, Release Capture), launch-fullscreen preference, display sleep assertion during a session, Keychain token storage, and window-close stops the session.

Acceptance criteria:

- [ ] Each menu command works and appears in the macOS accessibility tree
- [ ] Display sleep is prevented only while a session is presenting
- [ ] Closing the window or quitting deletes the session on the server

#### P06-039 Core: region-input preferences and Match cursor mouse scaling

- Epic: M1 | Labels: core, input | Type: feature | Estimate: 2 d | Depends on: P06-008

Apply the client-side half of /v1/me/region-input in the core so every platform behaves the same: mouse sensitivity 0.25 to 4, raw mouse, flip scroll, Nintendo A/B and X/Y swap, and Match cursor scaling by stream size, shown size and compositor size with fractional carry (input.md amendment 52).

Acceptance criteria:

- [ ] Golden tests cover sensitivity, carry accumulation, flip scroll and the Nintendo swap
- [ ] Match cursor auto, on and off produce the gains the web mouseScale.ts produces for five recorded cases
- [ ] Preferences load at sign-in and update without restarting a session

#### P06-040 Core: input capture lifecycle in policy; click to recapture

- Epic: M1 | Labels: core, input, macos | Type: feature | Estimate: 2 d | Depends on: none

Move capture state (captured, pointer locked, released) into the Rust policy so shells stop keeping three hand copies. Covers issue #214 (click to recapture), held-key release on capture loss, and zeroed gamepad state on release.

Acceptance criteria:

- [ ] Policy tests cover engage, Esc release, deliberate release chord, focus loss and HUD summon
- [ ] On release, every held key gets a key-up and each pad gets a zeroed gp
- [ ] Clicking the video recaptures on macOS; issue #214 is closed

#### P06-041 Controller and keyboard navigation of the macOS UI

- Epic: M1 | Labels: ui, macos, input | Type: feature | Estimate: 2 d | Depends on: P06-029, P06-030, P06-031

Outside a session the whole UI must be operable by keyboard and by controller, using the same focus order as the web client's roving focus. Controller input is read through GameController and mapped to semantic moves (up, down, left, right, accept, back, menu) in shared Swift so iOS and tvOS reuse it.

Acceptance criteria:

- [ ] The flow from sign-in to launch is operable with a controller only and with a keyboard only
- [ ] Focus is always visible; the accessibility snapshot records focus order for Home and Library
- [ ] Controller navigation stops while a session has input capture

#### P06-042 Fix first-launch flicker (41 surface rebinds)

- Epic: M1 | Labels: macos, media | Type: bug | Estimate: 1.5 d | Depends on: none

Issue #224: the first launch rebinds the present surface 41 times. Find the cause in the attach and reconfigure path and make the first session bind once.

Acceptance criteria:

- [ ] A regression test or log assertion shows at most 2 surface binds from launch to first frame
- [ ] No visible flicker in a screen recording of three cold launches

#### P06-044 macOS end-to-end pass, parity report and owner visual verdict

- Epic: M1 | Labels: macos, ui | Type: chore | Estimate: 1 d | Depends on: P06-028, P06-029, P06-030, P06-031, P06-032, P06-033, P06-034, P06-035, P06-036, P06-041, P06-038, P06-037, P06-039, P06-040, P06-042, P06-021

Run the full player flow on macOS against qdev, then assemble the parity report for the owner: every screen and state as a real screenshot from the running app beside its web reference, with diff figures and accessibility trees. The owner's verdict on this pack is the gate for UI work on iOS, tvOS and Linux. If the verdict is a rejection of the native approach, the fallback in spec 4.6 applies and M2 and M3 UI tickets are re-planned.

Acceptance criteria:

- [ ] A checklist of every flow in spec section 5 is filled in with pass or fail
- [ ] The parity report covers every screen in 5.1 and HUD state in 5.2 with side-by-side images, diff figures and element-offset tables
- [ ] Real screenshots over live video are included for HUD glass
- [ ] No session survives on the server
- [ ] The owner has recorded a verdict: accept, accept with listed fixes, or reject

#### P06-093 Web reference capture: PNGs and element boxes per screen and state

- Epic: M1 | Labels: ui | Type: feature | Estimate: 2 d | Depends on: none

Build scripts/design/capture-reference. It runs the Quasar web client from the Quasar checkout at the SHA in design/quasar-web.pin under Playwright with mocked API fixtures, and writes for each screen and state a PNG and a JSON file of element roles, names and bounding boxes. Fixtures are shared with the native snapshot harnesses so both sides render the same data. Viewports: 1600x900, 1180x820, 390x844, 844x390 and 1920x1080. Runs headless and local; qdev is not needed.

Acceptance criteria:

- [ ] One command writes design/reference/<screen>/<state>@<viewport>.png and .json for every screen in spec 5.1 and every HUD state in 5.2
- [ ] The mocked fixtures live in fixtures/ui and are plain JSON usable from Swift and Rust
- [ ] Captures are reproducible: two runs at the same pin differ by 0 pixels
- [ ] The Quasar repository is read, never modified; the web client is built in a temporary directory

#### P06-094 SwiftUI snapshot harness for every screen, with parity diff

- Epic: M1 | Labels: ui, macos | Type: feature | Estimate: 2.5 d | Depends on: P06-093

Extend the HudPreview target and scripts/dev/hud-preview.sh into a general preview harness. It mounts any real SwiftUI screen with the shared fixtures, renders it to a PNG in process with no screen or server, dumps the accessibility tree with frames, and compares both with the web reference: a pixel-diff figure, a side-by-side image, and a per-element box comparison driven by a small mapping file per screen.

Acceptance criteria:

- [ ] scripts/dev/ui-preview.sh --scene <screen> --state <state> --snapshot PATH works for every scene registered, with the screen locked
- [ ] The accessibility dump includes role, label and frame for every element
- [ ] scripts/design/parity-diff writes side-by-side PNG, pixel-diff percentage and a table of element offsets against the reference JSON
- [ ] A missing mapped element or control fails the command with a non-zero exit
- [ ] The existing HUD and library scenes run through the new harness and their current diff figures are recorded as the baseline

#### P06-095 Shared SwiftUI component kit from web primitives

- Epic: M1 | Labels: ui, macos, ios, tvos | Type: feature | Estimate: 2.5 d | Depends on: P06-023, P06-094

Build the shared building blocks in QuasarPlayerKit so screens are assembled, not restyled one by one: buttons (primary, default, danger), chips and status chips, cards, text fields, segmented control, slider, switch, toast, modal, glass surfaces, the 2:3 library tile with heart and play overlay, and focus ring. Each follows web/src/styles/primitives.css and components.css and uses generated tokens only. Views compile for macOS, iOS and tvOS.

Acceptance criteria:

- [ ] A component gallery scene renders every component in each state (rest, hover, pressed, focused, disabled)
- [ ] The gallery is compared with the web /styleguide route captured by the reference harness
- [ ] The kit builds for macOS, iOS and tvOS in check-apple-shells.sh
- [ ] Snapshot PNGs for every state named above are attached to the PR beside the web reference PNGs, with the recorded pixel-diff figure per state
- [ ] Mapped elements sit within 4 pt of the reference boxes in position and size at the reference viewport, or each exception is listed and justified in the PR
- [ ] The committed accessibility-tree snapshot matches the rendered tree and contains every control the reference lists

#### P06-096 Shared Apple application state in QuasarPlayerKit

- Epic: M1 | Labels: ui, macos, ios, tvos | Type: feature | Estimate: 2 d | Depends on: none

The macOS and iOS shells keep near-identical 900-line AppState types (architecture review 2026-09-04). Move the shared part into QuasarPlayerKit: FfiPlayer ownership, state observation, action dispatch, phase-to-view mapping and fixture injection for the harness. Platform shells keep only window, lifecycle and input code. This is what lets iOS and tvOS reuse the macOS screens.

Acceptance criteria:

- [ ] macOS and iOS shells use one shared state type; duplicated code is deleted
- [ ] The harness injects fixture state through the same type the app uses
- [ ] check-apple-shells.sh passes
- [ ] No behaviour change: the macOS shell self-tests pass unchanged

#### P06-097 Core: account, preferences and display actions on the Player

- Epic: M1 | Labels: core, protocol | Type: feature | Estimate: 3 d | Depends on: P06-008, P06-009

The Player does not model the endpoints the account pages and HUD need. Add typed actions and state for: profile and password change, devices (list, rename, revoke), /v1/me/ui-preferences, /v1/me/region-input, /v1/me/profile-preferences, /v1/me/play-history, session history, PUT /v1/me/steam-warm, and PATCH /v1/sessions/{id}/display. Expose them through FfiPlayer so every shell gets them once.

Acceptance criteria:

- [ ] Each endpoint has a typed action, a state projection and a policy test for success and failure
- [ ] ui-preferences PATCH sends only changed keys
- [ ] Password change over plain HTTP returns the HttpsRequired outcome
- [ ] Swift bindings regenerate cleanly and the binding-drift check passes

### M2 iOS, iPadOS and tvOS

Bring the GStreamer engine to iOS, reuse the shared SwiftUI screens on iOS and iPadOS, add touch input and the virtual gamepad, and bring the tvOS shell to feature and visual parity. Runs in parallel with M3 after the M1 verdict. Exit: on-device end-to-end runs on iPhone, iPad and Apple TV. Tickets: 14. Estimate: 28 agent-days.

#### P06-045 iOS media engine: GStreamer feature, static plugins, Metal present

- Epic: M2 | Labels: ios, media, core | Type: feature | Estimate: 3 d | Depends on: P06-005, P06-007

Turn the spike into the product path. Widen the Apple cfgs so the GStreamer engine and the Metal presenter build for iOS, register only the plugins used, link the patched applemedia plugin (HEVC reorder fix, AV1 codec data) for iOS slices, and replace NoMediaEngine in ffi_player.rs with one engine selector for all Apple targets.

Acceptance criteria:

- [ ] build-ios-core.sh produces device and simulator slices with the engine; check-apple-shells.sh passes
- [ ] The init log line reports applemedia=photon-patched on iOS
- [ ] H.264 and HEVC 1080p60 decode in hardware on device with FullFrameCpuCopies = 0
- [ ] HEVC decode p50 is <= 3 ms on device

#### P06-046 iOS audio session, microphone permission and background policy

- Epic: M2 | Labels: ios, core, media | Type: feature | Estimate: 2 d | Depends on: P06-045

Configure AVAudioSession for playback and for play-and-record when the microphone is on, handle route changes and interruptions, and define what the policy does when iOS suspends the app: keep the server session, drop media, and re-attach on return within the server's 120 s grace.

Acceptance criteria:

- [ ] Audio plays with the silent switch on and resumes after a phone-call interruption
- [ ] Microphone permission is requested only when the user enables the microphone
- [ ] Backgrounding for 30 s and returning re-attaches without a new launch; a policy test covers the transition
- [ ] Backgrounding beyond the grace period shows the session-ended card

#### P06-047 iOS and iPadOS shell on the shared SwiftUI screens

- Epic: M2 | Labels: ios, ui | Type: feature | Estimate: 2.5 d | Depends on: P06-044, P06-045, P06-096

Rebuild the iOS shell on the shared state type and the screens proven on macOS. Handle safe areas, orientation (free in the library, landscape in session on phones), status bar and home indicator hiding in session, Keychain storage, and iPad window resizing. Starts after the M1 owner verdict.

Acceptance criteria:

- [ ] The iOS shell shows every screen from spec 5.1 using shared views; no screen is a separate iOS copy without a stated reason
- [ ] Nothing is clipped on a notched device in either orientation
- [ ] The preview harness renders iOS scenes on the simulator and writes PNGs and accessibility trees
- [ ] check-apple-shells.sh passes

#### P06-048 Touch input: gesture layer on iOS

- Epic: M2 | Labels: ios, input | Type: feature | Estimate: 2 d | Depends on: P06-045, P06-040

Implement the web client's touch mapping natively on the video view: one-finger drag is relative motion with 10 px slop, tap is left click, press and hold 500 ms is right button held until lift, two-finger drag is scroll. Add an optional direct-touch mode that sends absolute ma positions. Thresholds live in the core so Android shares them.

Acceptance criteria:

- [ ] Gesture thresholds match capture.touch.test.ts cases, encoded as core tests
- [ ] Touches on HUD rects never reach the game
- [ ] Direct-touch mode sends ma followed by mb in order
- [ ] A three-finger tap summons the HUD

#### P06-049 iOS hardware keyboard, mouse and trackpad

- Epic: M2 | Labels: ios, input | Type: feature | Estimate: 2 d | Depends on: P06-045, P06-040

Support hardware keyboards through GCKeyboard with evdev mapping from the core keymap, and mice and trackpads through GCMouse with pointer lock on iPadOS for relative motion. Falls back to gesture input where pointer lock is unavailable.

Acceptance criteria:

- [ ] Key codes match the core keymap golden table for a full keyboard
- [ ] Relative mouse motion works with pointer lock on iPadOS
- [ ] Capture release restores the system pointer and sends key-ups

#### P06-050 iOS controllers through GameController

- Epic: M2 | Labels: ios, input | Type: feature | Estimate: 1.5 d | Depends on: P06-045

Map GCController extended gamepads to W3C standard gp messages using the shared Apple mapping in QuasarGamepadMapping, with multiple-controller assignment. Local haptic feedback is limited to UI navigation; game rumble needs a protocol amendment and is out of scope.

Acceptance criteria:

- [ ] Xbox, DualSense and MFi layouts produce the W3C button and axis order; mapping self-tests pass
- [ ] Two controllers get stable indexes across reconnects
- [ ] The capability report lists connected controllers

#### P06-051 Virtual gamepad overlay on iOS

- Epic: M2 | Labels: ios, input, ui | Type: feature | Estimate: 3 d | Depends on: P06-048, P06-023

A native on-screen gamepad for touch devices, net-new relative to the web client. Layout is described by a shared JSON spec (positions as fractions, sizes in points) so Android renders the same layout. It emits standard gp messages as a virtual pad, uses generated tokens, and gives light haptic feedback on press.

Acceptance criteria:

- [ ] The layout spec is in the core repo and has a schema test
- [ ] Sticks, triggers, dpad, face buttons, shoulders, start, back and guide all emit correct gp values; a test drives synthetic touches
- [ ] The overlay can be toggled from the HUD Input pane and hides when a physical controller connects
- [ ] Simulator snapshots at phone and tablet sizes and the accessibility tree are attached to the PR

#### P06-052 iOS and iPadOS UI: phone and tablet layouts and touch HUD

- Epic: M2 | Labels: ui, ios | Type: feature | Estimate: 2 d | Depends on: P06-047

Adapt the shared screens to phone and tablet sizes against the web client's small-screen reference: bottom tab bar, 44 pt minimum targets, HUD orientation handling and touch wording in the Input pane. Reference captures are the 390x844, 844x390 and 1180x820 viewports.

Acceptance criteria:

- [ ] States at phone portrait, phone landscape and tablet: Home, Library, Game, HUD open, Account
- [ ] No interactive target is smaller than 44 pt on phone layouts
- [ ] Snapshot PNGs for every state named above are attached to the PR beside the web reference PNGs, with the recorded pixel-diff figure per state
- [ ] Mapped elements sit within 4 pt of the reference boxes in position and size at the reference viewport, or each exception is listed and justified in the PR
- [ ] The committed accessibility-tree snapshot matches the rendered tree and contains every control the reference lists

#### P06-053 tvOS: adopt generated tokens, shared kit and the preview harness

- Epic: M2 | Labels: tvos, ui | Type: feature | Estimate: 2.5 d | Depends on: P06-023, P06-094, P06-095, P06-044

Replace hand-written colours, type and spacing in shells/tvos with PhotonTokens.swift and the shared component kit. Add tvOS scenes to the preview harness, rendered on the tvOS simulator with the shared fixtures. Install the simulator runtime locally if absent. Starts after the M1 owner verdict.

Acceptance criteria:

- [ ] No literal colour or font size remains in tvOS views; the lint check enforces it
- [ ] One command writes PNGs and accessibility trees for library, launch settings, session overlay and settings
- [ ] PNGs are compared with the web reference at 1920x1080 and the diff figures are recorded

#### P06-054 tvOS: feature parity with the 0.6 player scope

- Epic: M2 | Labels: tvos, ui | Type: feature | Estimate: 3 d | Depends on: P06-053, P06-016, P06-014, P06-039, P06-097

Bring the SwiftUI tvOS shell to the phase 1 scope: Home shelves and favourites, launch options cascade, the 0.6 failure cards, session overlay with Games, Stats and Display panes, takeover and reconnect cards, and the account subset that makes sense on a TV (devices, overlay preferences, sign out).

Acceptance criteria:

- [ ] Each screen in spec 5.4 exists and is reachable with the Siri Remote and with a controller
- [ ] Launch options come from the same core projection the macOS UI uses
- [ ] Snapshot PNGs beside the 1920x1080 web reference, diff figures and accessibility trees for every screen are attached to the PR
- [ ] check-apple-shells.sh passes

#### P06-055 tvOS: land draft #268 and verify HEVC on device

- Epic: M2 | Labels: tvos, media | Type: chore | Estimate: 1 d | Depends on: P06-021

Finish the pending tvOS work: verify on the Apple TV that the patched applemedia plugin removes the 16-frame HEVC hold at 1080p60, verify H.264 1080p60 launches without warning or crash, then land draft PR #268 (game category, Game Mode, display matching).

Acceptance criteria:

- [ ] The device log shows applemedia=photon-patched and real decoder evidence for H.264 and HEVC
- [ ] HEVC 1080p60 decode p50 is <= 3 ms on device
- [ ] PR #268 is verified at 60 and 120 fps and merged
- [ ] docs/evidence gains a dated tvOS device record; the hand-off to the owner names host, port and where credentials live

#### P06-056 tvOS: focus model and Siri Remote mapping

- Epic: M2 | Labels: tvos, input | Type: feature | Estimate: 1.5 d | Depends on: P06-054

Implement the focus model in spec 5.4. Outside a session the focus engine owns navigation. In a session the Siri Remote touch surface drives relative pointer motion, click is left button, Play/Pause toggles the session overlay, and Menu/Back opens the overlay first and leaves only on a second press.

Acceptance criteria:

- [ ] Every focusable element is reachable; focus order is recorded in the accessibility snapshot
- [ ] Back never ends a session without confirmation
- [ ] A controller's guide chord and the remote's Play/Pause both open the overlay

#### P06-057 iOS and iPadOS on-device end-to-end pass

- Epic: M2 | Labels: ios, ui | Type: chore | Estimate: 1 d | Depends on: P06-047, P06-046, P06-048, P06-049, P06-050, P06-051, P06-052

Run the full flow on a physical iPhone and iPad against qdev and record evidence.

Acceptance criteria:

- [ ] The section 5 checklist is filled in for phone and tablet
- [ ] First frame, decode p50 and p95, present cadence and FullFrameCpuCopies are recorded for a 10-minute 1080p60 session
- [ ] Device screenshots and accessibility trees are in the review pack; the owner has recorded a verdict
- [ ] No session survives on the server

#### P06-058 tvOS on-device end-to-end pass

- Epic: M2 | Labels: tvos, ui | Type: chore | Estimate: 1 d | Depends on: P06-054, P06-055, P06-056

Run the full flow on the Apple TV against qdev and record evidence.

Acceptance criteria:

- [ ] The section 5 checklist is filled in for tvOS
- [ ] Decode and cadence numbers are recorded for a 10-minute 1080p60 session
- [ ] Device screenshots are in the review pack; the owner has recorded a verdict
- [ ] No session survives on the server

### M3 Linux

Bring the GTK4/libadwaita shell to parity, prove the Linux present path, and package it. Runs in parallel with M2 after the M1 verdict. Exit: end-to-end run on the gpu-test from the packaged build. Tickets: 8. Estimate: 16.5 agent-days.

#### P06-059 Linux GTK4 UI: tokens, Home, Library, Game and launch

- Epic: M3 | Labels: linux, ui | Type: feature | Estimate: 3 d | Depends on: P06-044, P06-023, P06-098, P06-016, P06-097

Bring the existing GTK4/libadwaita shell to parity with the web reference for the pre-session screens, using photon-tokens.css in place of the hand-written style.css: connect and sign-in, Home with shelves, Library with sort, filter and search, Game page, launch options cascade, loader and failure cards. Starts after the M1 owner verdict and follows the macOS screens as the worked example.

Acceptance criteria:

- [ ] States per screen match the lists in the corresponding macOS tickets
- [ ] style.css contains no literal colours; it imports generated tokens
- [ ] Keyboard and controller navigation covers sign-in to launch
- [ ] Snapshot PNGs for every state named above are attached to the PR beside the web reference PNGs, with the recorded pixel-diff figure per state
- [ ] Mapped elements sit within 4 pt of the reference boxes in position and size at the reference viewport, or each exception is listed and justified in the PR
- [ ] The committed accessibility-tree snapshot matches the rendered tree and contains every control the reference lists

#### P06-060 Linux present path: measure and prove zero-copy

- Epic: M3 | Labels: linux, media | Type: feature | Estimate: 2 d | Depends on: P06-021

The Wayland zero-copy claim is unmeasured. Instrument the decode-to-present path (nvh264dec or VA, GL or dmabuf memory, gtk4paintablesink, graphics offload) and remove any full-frame download. Add the scaling modes through the shared presenter setting.

Acceptance criteria:

- [ ] Instrumentation reports FullFrameCpuCopies = 0 for H.264 and HEVC on the gpu-test NVIDIA path
- [ ] Software decode is rejected with a typed failure, never used silently
- [ ] Decode p50 and present cadence are recorded for 1080p60
- [ ] Contain, cover, stretch and integer modes work

#### P06-061 Linux input: keyboard, relative pointer, gamepads

- Epic: M3 | Labels: linux, input | Type: feature | Estimate: 2 d | Depends on: P06-040, P06-039

Bring Linux input to the shared capture policy: evdev key codes, Wayland pointer constraints and relative pointer for mouse look, scroll, gamepads through the existing gamepad.rs with W3C mapping, and the compositor shortcut inhibitor so Esc and system chords reach the game when captured.

Acceptance criteria:

- [ ] Key and gamepad golden tables match the core fixtures
- [ ] Relative motion works under pointer lock on the gpu-test weston session
- [ ] Capture release sends key-ups and zeroed pads

#### P06-062 Linux audio sink ring and latency

- Epic: M3 | Labels: linux, media | Type: bug | Estimate: 1.5 d | Depends on: none

Issue #222: pipewiresink has no ring-buffer terms, so the delay budget cannot be applied. Make the delay budget effective on PipeWire and Pulse, and report sink latency in telemetry.

Acceptance criteria:

- [ ] The delay budget's ring terms are applied on the chosen sink, shown in the photon-audio log line
- [ ] Audio lead is measured and recorded on the gpu-test
- [ ] No underruns over a 10-minute run

#### P06-063 Linux packaging: Flatpak, or AppImage per the spike

- Epic: M3 | Labels: linux | Type: feature | Estimate: 2.5 d | Depends on: P06-092, P06-059

Package the Linux client in the format the spike selected: a Flatpak bundle and self-hosted repository on the GNOME runtime with the NVIDIA GL extension and VA drivers, or an AppImage with bundled GStreamer if Flatpak failed. Include the licence manifest. Built on the gpu-test; no hosted CI. Flathub submission is not planned.

Acceptance criteria:

- [ ] One script produces the package on the gpu-test
- [ ] The package runs a qdev session with hardware decode on the gpu-test and starts on a clean Fedora and a clean Ubuntu LTS container
- [ ] The SBOM and licence manifest list every bundled GStreamer plugin
- [ ] Install and run steps are documented

#### P06-064 Linux end-to-end pass on the gpu-test

- Epic: M3 | Labels: linux, ui | Type: chore | Estimate: 1 d | Depends on: P06-059, P06-099, P06-060, P06-061, P06-062

Run the full flow on the gpu-test against qdev and record evidence. gpu-test only; no rig infrastructure changes.

Acceptance criteria:

- [ ] The section 5 checklist is filled in for Linux
- [ ] First frame, decode, cadence and FullFrameCpuCopies are recorded for a 10-minute 1080p60 session
- [ ] Weston screenshots and accessibility trees are in the review pack; the owner has recorded a verdict
- [ ] No session survives on the server

#### P06-098 Linux UI snapshot harness

- Epic: M3 | Labels: linux, ui | Type: feature | Estimate: 1.5 d | Depends on: P06-023, P06-093

Give the GTK4 shell the same preview capability as the Apple shells: a mode that mounts any real screen with the shared fixtures under headless weston on the gpu-test, writes a PNG, dumps the AT-SPI accessibility tree with extents, and runs the parity diff against the web reference.

Acceptance criteria:

- [ ] One command per screen and state writes PNG and accessibility tree on the gpu-test with no server
- [ ] The parity-diff tool accepts the AT-SPI dump and reports element offsets
- [ ] The current library and HUD are captured and their diff figures recorded as the baseline

#### P06-099 Linux GTK4 UI: HUD, session cards and Account

- Epic: M3 | Labels: linux, ui | Type: feature | Estimate: 3 d | Depends on: P06-059

The in-session HUD (pill, shelf, docking, auto-hide, Games, Input, Stats and Display panes), reconnect and takeover cards, end-of-session summary, and the Account screens, in GTK4 over the video widget.

Acceptance criteria:

- [ ] States match the lists in the macOS HUD, session-card and Account tickets
- [ ] Exit, capture, fullscreen, microphone and chevron controls are present in the AT-SPI tree
- [ ] With the HUD visible FullFrameCpuCopies stays 0 in a live run
- [ ] Snapshot PNGs for every state named above are attached to the PR beside the web reference PNGs, with the recorded pixel-diff figure per state
- [ ] Mapped elements sit within 4 pt of the reference boxes in position and size at the reference viewport, or each exception is listed and justified in the PR
- [ ] The committed accessibility-tree snapshot matches the rendered tree and contains every control the reference lists

### M4 Certification and distribution

Meet the performance budgets, close the audio-lead and lifecycle issues, ship TestFlight builds with GStreamer LGPL compliance, and re-verify against the 0.6.0 tag. Exit: macOS, iOS, iPadOS, tvOS and Linux meet the definition of done. Tickets: 11. Estimate: 21 agent-days.

#### P06-074 Fix the ~220 ms audio lead

- Epic: M4 | Labels: core, media, macos | Type: bug | Estimate: 2.5 d | Depends on: P06-021

Issues #209 and #225: audio arrives about 220 ms ahead of sink play time. Run the owed A/B (sink buffer 40, 60 and 200 ms; read lead_ms, queue_ms, sink_reported_ms, overruns), find where the lead accumulates, and make the delay budget hold audio within the target.

Acceptance criteria:

- [ ] Audio lead is <= 60 ms p50 on macOS in a 10-minute run with zero underruns
- [ ] The same budget holds on Linux and iOS, or per-platform deviations are recorded
- [ ] Lip-sync offset measured with the bench app is within +/- 40 ms

#### P06-075 On-screen glass-to-glass and present cadence measurement

- Epic: M4 | Labels: macos, media | Type: feature | Estimate: 2 d | Depends on: P06-044

ADR-0002 lists glass-to-glass and present cadence as unmeasured because every run was headless. Measure them on a real display using abs-capture-time and present timestamps, and record the budgets in section 6 as measured values.

Acceptance criteria:

- [ ] Glass-to-glass p50, p95 and p99 are recorded for 1080p60 and 1440p120 on macOS
- [ ] Present interval SD is recorded with the HUD hidden and with the pill visible
- [ ] ADR-0002 is updated from provisional to selected, or the rejection condition that fired is named

#### P06-076 Impaired-network runs with client-side impairment

- Epic: M4 | Labels: core, media | Type: chore | Estimate: 1.5 d | Depends on: P06-021

Exercise the provisional floor (80 ms RTT, +/- 20 ms jitter, 2% loss, short bursts) with impairment applied on the client machine only. Rig network settings are never changed.

Acceptance criteria:

- [ ] Impairment is applied locally and removed after the run; the method is documented
- [ ] A session sustains 10 minutes at the floor with bounded queues
- [ ] Recovery time after a 2 s blackout is recorded
- [ ] The MTU shrink path (1200 down to 900) is observed or recorded as not triggered

#### P06-077 FFI lifecycle torture gate through Swift bindings

- Epic: M4 | Labels: core, ios | Type: feature | Estimate: 2 d | Depends on: P06-045

The reset spec requires 1,000 randomised lifecycle sequences (cancel, surface destroy, background, reconnect, stop) with bounded shutdown and no deadlock. Run it through the fake engine in Rust and through the Swift bindings on macOS and iOS. The Kotlin run moves to the deferred Android project.

Acceptance criteria:

- [ ] 1,000 sequences pass in Rust with a fixed seed recorded
- [ ] 200 sequences pass through Swift bindings on macOS and 200 on the iOS simulator
- [ ] Worst shutdown time is recorded and is <= 250 ms

#### P06-078 Remove lock contention on the frame path

- Epic: M4 | Labels: core, media | Type: feature | Estimate: 2 d | Depends on: none

From the 2026-09-04 architecture review: push_metric takes a global mutex and drains under lock on the streaming thread, and the latency instrument is shared across three threads behind a mutex. Replace with lock-free or per-thread buffers.

Acceptance criteria:

- [ ] No mutex is acquired on the streaming thread per frame; a test or lint documents it
- [ ] Decode-to-present p99 does not regress in a 10-minute run
- [ ] Telemetry values match before and after within sampling noise

#### P06-079 Accessibility pass on every platform

- Epic: M4 | Labels: ui, macos, ios, linux, tvos | Type: feature | Estimate: 2 d | Depends on: P06-044, P06-057, P06-064, P06-058

Check every native UI with VoiceOver (macOS, iOS, tvOS) and Orca (Linux): labels, focus order, reduced motion, scalable text and contrast.

Acceptance criteria:

- [ ] check-accessibility-labels.py covers every SwiftUI view and passes; the Linux AT-SPI dump has a name for every control
- [ ] Token contrast pairs meet WCAG AA; the contrast self-test covers both themes
- [ ] Reduced-motion and largest Dynamic Type scenarios have snapshots
- [ ] A manual screen-reader smoke result per platform is recorded

#### P06-080 macOS notarised DMG

- Epic: M4 | Labels: macos | Type: feature | Estimate: 1.5 d | Depends on: P06-044

Keep the direct-distribution path working as the developer and fallback channel: package-macos.sh produces a Developer ID signed, notarised DMG with the staged GStreamer libraries, SBOM and notices.

Acceptance criteria:

- [ ] test-package-macos-layout.sh and validate-gstreamer-compliance.sh pass
- [ ] The notarised app runs on a second Mac account with no developer tools
- [ ] The SBOM lists Rust and GStreamer components and the MIT licence

#### P06-081 iOS and tvOS TestFlight builds with GStreamer LGPL compliance

- Epic: M4 | Labels: ios, tvos | Type: feature | Estimate: 3 d | Depends on: P06-057, P06-058, P06-090

iOS and tvOS link GStreamer statically. Meet LGPL 2.1 section 6 as an engineering task: publish with each release the source (Photon is MIT), the build scripts, the patched plugin sources, and a relinkable object archive of the app, plus in-app notices. A dynamic GStreamer framework is the alternative if relinkable objects prove impractical; choose one and record why. Then produce TestFlight builds for iOS, iPadOS and tvOS.

Acceptance criteria:

- [ ] A script produces the relinkable artefact set, and a test relinks the app against a rebuilt GStreamer and launches it
- [ ] docs/licenses/gstreamer-apple-static.md lists every linked plugin and its licence from the build manifest; no GPL plugin is linked
- [ ] The in-app licence screen shows the GStreamer notices and where to get the artefacts
- [ ] TestFlight builds for iOS and tvOS upload from this Mac and install on the test devices

#### P06-082 Re-verify against the Quasar 0.6.0 tag

- Epic: M4 | Labels: protocol, core | Type: chore | Estimate: 1.5 d | Depends on: P06-021

When Quasar tags 0.6.0, diff the tagged protocol SHA against ab2f4ac, re-pin if it moved (standing approval applies), regenerate, re-capture the web reference at the tagged SHA, and rerun the conformance run and one end-to-end pass per platform. Start when the tag exists; until then this ticket is waiting.

Acceptance criteria:

- [ ] The protocol diff is summarised with every player-visible change listed
- [ ] The conformance run passes against a server built from the tag
- [ ] The web reference is re-captured at the tag and screens whose reference changed are listed
- [ ] Each platform has a dated smoke result against the tag; any new MUST item is filed as a ticket

#### P06-083 Refresh STATUS.md from current evidence

- Epic: M4 | Labels: core | Type: chore | Estimate: 0.5 d | Depends on: P06-082

Rewrite docs/STATUS.md from current evidence at the end of phase 1 and update CLAUDE.md and AGENTS.md where they have drifted.

Acceptance criteria:

- [ ] STATUS.md cites an evidence file for every claim, per platform
- [ ] The Android section states that it is deferred and why

#### P06-100 macOS TestFlight build under App Sandbox

- Epic: M4 | Labels: macos | Type: feature | Estimate: 2.5 d | Depends on: P06-080, P06-090

Produce a macOS build for TestFlight. That requires App Sandbox and Apple Distribution signing, which the Developer ID build does not use. Add the entitlements (network client, audio input, Bluetooth and USB for controllers), check GStreamer plugin loading from the bundle under library validation, check raw mouse capture, Keychain and fullscreen in the sandbox, and upload from this Mac.

Acceptance criteria:

- [ ] A sandboxed build signs with Apple Distribution and passes App Store Connect validation
- [ ] A qdev session works in the sandboxed build: video, audio, microphone, keyboard, raw mouse, controller
- [ ] The build is available to internal testers in TestFlight
- [ ] Any capability lost under the sandbox is listed; if a MUST feature is lost, the DMG stays the macOS channel and the ticket records why

### P2 WebTransport and PyroWave (after phase 1)

Second transport and the PyroWave codec. Not part of phase 1. Re-plan these tickets when Quasar 0.6.1 settles the contract and flips the default transport. Tickets: 6. Estimate: 15 agent-days.

#### P06-084 Spike: WebTransport client in the Rust core

- Epic: P2 | Labels: core, media, protocol | Type: spike | Estimate: 3 d | Depends on: P06-082

Prototype wt_proto 1 in Rust with a QUIC and HTTP/3 WebTransport crate: connect with certificate-hash pinning, hello and hello_ack, receive video datagrams, reassemble, and feed the platform decoder outside webrtcbin. Decides whether the GStreamer decode elements can be reused through appsrc.

Acceptance criteria:

- [ ] A qdev WebTransport session shows video on macOS
- [ ] Capture-to-present is compared with WebRTC on the same session profile
- [ ] The verdict names the crate, the decode path and the work items

#### P06-085 WebTransport session, control stream, fallback ladder

- Epic: P2 | Labels: core, protocol | Type: feature | Estimate: 3 d | Depends on: P06-084

Implement the transport seam: transport-token minting, control stream framing, ping/pong clock offset, close codes, the 10 s connect deadline, and fallback to WebRTC with the contract's reasons and the transport.fallback trace event.

Acceptance criteria:

- [ ] Policy tests cover each fallback reason and the no-fallback rule on 4410
- [ ] A forced failure falls back to WebRTC within the deadline in a live run

#### P06-086 WebTransport media receive: reassembly, NACK, feedback, audio

- Epic: P2 | Labels: core, media | Type: feature | Estimate: 3 d | Depends on: P06-085

Video and audio receive over datagrams: fragment reassembly, NACK and nack_miss handling, 50 ms feedback for the host rate controller, config_id changes, FEC, adaptive audio jitter buffer and the wt_* telemetry keys.

Acceptance criteria:

- [ ] Loss tests at 1%, 2% and 5% recover without persistent freezes
- [ ] Feedback is sent every 50 ms; the host rate loop adapts in a live run
- [ ] wt_* metrics are accepted by the stats endpoint

#### P06-087 WebTransport input and microphone

- Epic: P2 | Labels: core, input | Type: feature | Estimate: 2 d | Depends on: P06-085

Send state-changing input on the control stream and continuous input as datagrams with the 100 ms reliable settle, and send microphone Opus on channel 0x05.

Acceptance criteria:

- [ ] Golden tests pin the channel choice per message type
- [ ] Held keys are released after silence and on takeover

#### P06-088 Advertise WebTransport in the device report and UI

- Epic: P2 | Labels: core, ui, protocol | Type: feature | Estimate: 1 d | Depends on: P06-086, P06-087

Populate webtransport and webcodecs probe keys truthfully per platform once the transport passes, so the server can select it. No player-facing transport setting, matching the web client.

Acceptance criteria:

- [ ] The probe claims WebTransport only on platforms where the live gate passed
- [ ] The Stats pane shows the active transport

#### P06-089 Spike: PyroWave compute decoder on Metal

- Epic: P2 | Labels: core, media, macos | Type: spike | Estimate: 3 d | Depends on: P06-086

Assess a native port of the PyroWave WGSL reference decoder to Metal compute (and Vulkan compute for Linux and Android), fed by the WebTransport block datagrams.

Acceptance criteria:

- [ ] One PyroWave frame from a qdev LAN session decodes on macOS
- [ ] Decode time and the size of the port are recorded
- [ ] The verdict recommends build, defer or drop per platform

### D Android (deferred)

Android phone, tablet and Android TV. Deferred: the owner has no Android hardware. Outside phase 1. Content is kept so the work can start when hardware exists; it reuses the core, tokens, reference captures and the screens proven on Apple platforms. Tickets: 13. Estimate: 31 agent-days.

#### P06-003 Spike: GStreamer Android engine (webrtcbin, MediaCodec, Surface)

- Epic: D | Labels: android, media, core | Type: spike | Estimate: 3 d | Depends on: none

Decide the Android media engine (spec 4.3). Cross-compile the core with gst-rs against the official GStreamer Android binaries, connect to a qdev session with the harness policy, decode with the androidmedia plugin and render to a SurfaceView. If the GL path misses the latency budget, try path B: webrtcbin for transport and an NDK AMediaCodec bound directly to the Surface. Time box: 3 days.

Acceptance criteria:

- [ ] A qdev session shows H.264 1080p60 video and plays audio on an arm64 Android device (emulator results are recorded as non-certifying)
- [ ] HEVC decodes in hardware on the same device, or the device limitation is recorded
- [ ] No full-frame CPU copy between decoder and display is shown by instrumentation; decoder-queue-to-render latency p50 and p95 are recorded (go: p50 <= 12 ms, p95 <= 25 ms)
- [ ] First frame from track attach is <= 300 ms; native library size per ABI is recorded (go: <= 45 MB arm64); ELF segments are 16 KB aligned
- [ ] Verdict in docs/research/android-media-engine-spike.md selects path A, path B, or the libwebrtc Android SDK adapter, with the numbers

#### P06-004 Spike: Android shell skeleton (UniFFI Kotlin, Compose over SurfaceView)

- Epic: D | Labels: android, core, ui | Type: spike | Estimate: 2 d | Depends on: none

Prove the non-media half of Android. Generate UniFFI Kotlin bindings for FfiPlayer, sign in to qdev through an OkHttp HttpTransport, and show a Compose overlay above a SurfaceView with touches passing through outside the overlay.

Acceptance criteria:

- [ ] FfiPlayer is callable from Kotlin; sign-in and library load against qdev succeed in an instrumented run
- [ ] A Compose HUD stub renders above a SurfaceView test pattern; a device screenshot is attached
- [ ] Touches outside the overlay reach the native view
- [ ] The Gradle plus cargo-ndk build runs locally with one command and is documented

#### P06-065 Android project: Gradle, cargo-ndk, UniFFI Kotlin, transport, Keystore

- Epic: D | Labels: android, core | Type: feature | Estimate: 2.5 d | Depends on: P06-004

Create shells/android. Build the core for arm64-v8a and x86_64 with cargo-ndk, generate UniFFI Kotlin bindings with a drift check, implement HttpTransport on OkHttp with the core's trust policy and pins, and store the token and device_key in the Android Keystore.

Acceptance criteria:

- [ ] One script builds a debug APK locally
- [ ] A binding-drift check fails when the Kotlin bindings are stale
- [ ] Sign-in and library load work against qdev; certificate pinning is enforced by a test
- [ ] The token survives restart and is cleared on sign-out

#### P06-066 Android media engine adapter

- Epic: D | Labels: android, media, core | Type: feature | Estimate: 3 d | Depends on: P06-003, P06-065

Implement the engine path the spike selected (expected: GStreamer webrtcbin with MediaCodec decode to the SurfaceView) as media_gstreamer/android.rs behind MediaCandidate, including audio output, microphone, low-latency decoder keys, and the shared jitter and playout policy.

Acceptance criteria:

- [ ] H.264 and HEVC 1080p60 decode in hardware with no full-frame CPU copy
- [ ] Audio plays and the microphone sends; mute does not renegotiate
- [ ] Surface destroy and recreate (rotation, background) does not crash and re-binds within 500 ms
- [ ] The 100-cycle attach and stop test passes on device

#### P06-067 Android capability probe

- Epic: D | Labels: android, core | Type: feature | Estimate: 1.5 d | Depends on: P06-065

Build the device report from MediaCodecList (hardware decoders, profiles, levels, low-latency feature), display modes and refresh rates, and connected controllers. Report a codec as true only when a hardware decoder exists.

Acceptance criteria:

- [ ] The report matches the golden shape and is <= 8 KB
- [ ] A codec with only a software decoder is reported false
- [ ] Probe results for the reference phone and TV device are recorded in docs/evidence

#### P06-068 Android shell: activity, SurfaceView, lifecycle, Compose tokens and kit

- Epic: D | Labels: android, ui | Type: feature | Estimate: 3 d | Depends on: P06-065, P06-023, P06-044

Build the Android shell around the SurfaceView: single activity, immersive mode, cutouts, orientation, background and foreground handling, back gesture. Add the Compose generator to the token pipeline and port the component kit to Compose with a JVM screenshot harness that feeds the parity diff.

Acceptance criteria:

- [ ] PhotonTokens.kt is generated from the same tokens.json; no literal colours in Compose code
- [ ] A component gallery screenshot test compares the Compose kit with the web /styleguide reference
- [ ] Back in a session opens the HUD first
- [ ] The app survives rotation and background/foreground during a session

#### P06-069 Android input: touch, keyboard, mouse, controllers

- Epic: D | Labels: android, input | Type: feature | Estimate: 3 d | Depends on: P06-066, P06-040, P06-048

Touch gestures using the core thresholds, hardware keyboard with evdev mapping, mouse with pointer capture for relative motion, and controllers through InputDevice mapped to W3C standard gp with multiple-controller assignment.

Acceptance criteria:

- [ ] Gesture tests share the core cases used on iOS
- [ ] Key and gamepad golden tables match the core fixtures
- [ ] Pointer capture gives relative motion with a mouse; release restores the pointer
- [ ] Two controllers keep stable indexes

#### P06-070 Virtual gamepad overlay on Android

- Epic: D | Labels: android, input, ui | Type: feature | Estimate: 2 d | Depends on: P06-051, P06-069

Render the shared virtual gamepad layout spec natively on Android with generated tokens and haptic feedback on press.

Acceptance criteria:

- [ ] The same layout spec file drives iOS and Android
- [ ] Synthetic-touch tests cover every control
- [ ] Screenshot tests at phone and tablet sizes and the accessibility tree are attached to the PR

#### P06-071 Android TV support

- Epic: D | Labels: android, input | Type: feature | Estimate: 2 d | Depends on: P06-101, P06-102

Make the same APK work on Android TV: leanback launcher entry and banner, D-pad and controller navigation of the Compose UI with the tvOS focus rules, TV display-mode selection, and no touch-only affordances.

Acceptance criteria:

- [ ] The app appears on the Android TV launcher and passes the touchscreen-not-required manifest rule
- [ ] Sign-in to launch is operable with a D-pad remote only
- [ ] A snapshot at 1920x1080 and its accessibility tree are attached to the PR

#### P06-072 Android packaging, signing and Play Store internal track

- Epic: D | Labels: android | Type: feature | Estimate: 2 d | Depends on: P06-066, P06-102

Produce a signed release AAB and APK locally with ABI splits, 16 KB page-size compliance, the licence notices screen and the GStreamer licence manifest, and upload to the Play Store internal testing track.

Acceptance criteria:

- [ ] One script produces signed artefacts with a locally held key that is not in the repository
- [ ] zipalign and the 16 KB ELF check pass
- [ ] The licence screen lists GStreamer and other third-party notices
- [ ] The build is installable from the Play internal track; APK size per ABI is recorded

#### P06-073 Android phone and Android TV end-to-end pass

- Epic: D | Labels: android, ui | Type: chore | Estimate: 1 d | Depends on: P06-069, P06-070, P06-071, P06-067, P06-072

Run the full flow on a physical Android phone and an Android TV device against qdev and record evidence.

Acceptance criteria:

- [ ] The section 5 checklist is filled in for phone and TV
- [ ] First frame, decode, cadence and copy count are recorded for a 10-minute 1080p60 session
- [ ] 200 lifecycle torture sequences pass through the Kotlin bindings
- [ ] Device screenshots beside web references are in the review pack; the owner has recorded a verdict
- [ ] No session survives on the server

#### P06-101 Android Compose UI: connect, Home, Library, Game, launch

- Epic: D | Labels: android, ui | Type: feature | Estimate: 3 d | Depends on: P06-068

The pre-session screens in Jetpack Compose against the web reference at phone and tablet viewports, following the macOS and iOS screens as worked examples.

Acceptance criteria:

- [ ] States per screen match the lists in the corresponding macOS tickets
- [ ] Snapshot PNGs for every state named above are attached to the PR beside the web reference PNGs, with the recorded pixel-diff figure per state
- [ ] Mapped elements sit within 4 pt of the reference boxes in position and size at the reference viewport, or each exception is listed and justified in the PR
- [ ] The committed accessibility-tree snapshot matches the rendered tree and contains every control the reference lists

#### P06-102 Android Compose UI: HUD, session cards, Account

- Epic: D | Labels: android, ui | Type: feature | Estimate: 3 d | Depends on: P06-101, P06-066

The in-session HUD, reconnect and takeover cards, summary and Account screens in Compose over the SurfaceView.

Acceptance criteria:

- [ ] States match the lists in the macOS HUD, session-card and Account tickets
- [ ] With the HUD visible no full-frame CPU copy is introduced
- [ ] Snapshot PNGs for every state named above are attached to the PR beside the web reference PNGs, with the recorded pixel-diff figure per state
- [ ] Mapped elements sit within 4 pt of the reference boxes in position and size at the reference viewport, or each exception is listed and justified in the PR
- [ ] The committed accessibility-tree snapshot matches the rendered tree and contains every control the reference lists
