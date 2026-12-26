# Legacy shell parity checklist and entitlements rationale

The SwiftUI shells (`shells/macos`, `shells/ios`, `shells/tvos`, `shells/apple-shared`), the GTK4
Linux shell (`shells/linux`) and the UniFFI layer in `core` were deleted on 2026-12-06 (owner
approval; ADR-0004 had already made the GPUI app, `shells/photon`, the only UI). Git history keeps
all of it: **the last commit that contains the legacy code is `c882d603`.** Read it with
`git show c882d603:shells/macos/...`.

This note keeps two things that would otherwise go with the code: what the legacy shells did,
checked against the GPUI app, and why each entitlement was chosen.

## 1. Parity checklist

Status is `yes` (the GPUI app has it), `partial` (some of it, or on some platforms) or `no`.
"Not re-verified" means the status comes from reading the sources, not from running both apps.
Paths are under `shells/photon/` unless stated.

### Accounts, servers, trust

| Legacy behaviour | Status | Where in GPUI |
|---|---|---|
| Server list, add, remove, one entry per origin | yes | `src/account_view.rs`, `src/storage.rs`, `core::storage` |
| Certificate review and pin (SHA-256 shown, trust on confirm) | yes | `src/account_view.rs`; `core::control_http::review_certificate` |
| Plain-HTTP (LAN) acknowledgement per server | yes | `core::server_url::LAN_ACKNOWLEDGEMENT_MESSAGE` |
| Sign-in, token restore, optional saved password | yes | `src/storage.rs` (`Storage::restore`) |
| Keychain storage with user interaction off, device key, per-origin binding | yes | `src/platform/keychain.rs`. Services are `com.quasar.photon.gpui.*`, not the Swift `com.quasar.photon.*` |
| Migrate the Swift app's servers, tokens and device key | no | Deliberate: the GPUI app registers as its own device. See README "Differences from the Apple shells" |
| Address edit (`ServerAddressChange`) | partial | Rule is in `core::storage::change_address`; no screen calls it yet |
| Dev token login (`PHOTON_DEV_*`, debug builds) | yes | `src/dev_login.rs` |
| Forget dev keychain items | yes | `--forget-dev-keychain`, debug builds |
| Secrets on Linux | yes, better | `src/platform/linux/vault.rs` (Secret Service, portal file, plain-file fallback). The GTK shell kept tokens in a `0600` file and never saved passwords |

### Library and launch

| Legacy behaviour | Status | Where in GPUI |
|---|---|---|
| Library grid, search, filters, sections | yes | `src/library_view.rs`, `src/model/library.rs` |
| Home, Continue playing | yes | `src/home_view.rs` |
| Command palette (⌘K quick launcher) | yes | `src/library_view.rs`, `src/model/browse.rs` |
| App detail page, per-device profile eligibility | yes | `src/game_view.rs`, `src/model/game.rs` |
| Manual launch options (codec, frame rate, resolution), remembered per server, account and game | yes | `src/model/launch_options.rs`; policy in `core::capability` and `core::player` (`ProfileOption`, `ProfilePreferences`) |
| "Request high profile" setting | no | Replaced by the launch options and the account's default launch profile |
| Resumable session, resume instead of relaunch | yes | `src/model/account.rs` (`resume`, `end`), `src/model/session_life.rs` |
| Stale-session cleanup on launch | partial | Core's player owns it; the shell has no separate step. Not re-verified |
| Launch ladder loader (rungs, stall, capacity wait, admission failure card) | yes | `src/loader_view.rs`, `src/model/loading.rs` |
| One control to leave during launch (HUD power button cancels while the loader shows) | yes | `src/loader_view.rs`, `src/runtime.rs` (cancel) |
| Capability probing and the codec report | yes | `core::capability`; shell supplies the device facts in `src/device.rs` |
| tvOS decode claims from fixture decodes, HEVC withheld on stock `applemedia` | yes | `core` `tvos_probe` and `tvos-patched-applemedia`; `scripts/build/build-gstreamer-patched-tvos.sh` |

### In-session

| Legacy behaviour | Status | Where in GPUI |
|---|---|---|
| Metal video presentation, display-link pacing | yes | `src/platform/macos/video_host.rs`, `display_link.rs` |
| Linux video | yes, different | Wayland dmabuf subsurface (`src/platform/linux/video_host.rs`), not `gtk4paintablesink` |
| HUD: signal, frame rate, latency, sparklines, dock, auto-hide, power action | yes | `src/hud_view.rs`, `src/model/hud.rs`, `src/model/session_hud.rs` |
| HUD signal and frame-rate toggles | yes | Account, In-session overlay section |
| Keyboard and mouse capture, release chord, modifier tracking, forward-nothing-until-captured rule | yes | `src/game_input.rs`, `src/platform/macos/macos_input.rs`; `core::input_capture` |
| Pointer lock on Linux | yes, better | `src/platform/linux/wayland_input.rs`. The GTK shell sent absolute motion only: GTK4 exposes no pointer lock |
| Gamepad capture, slots, mapping, directional repeat | yes | `src/platform/apple_gamepad.rs`, `src/platform/linux/gamepad.rs`, `core::input` |
| Gamepad drives the UI outside a session (roving focus) | yes | `src/model/spatial.rs`, `src/model/pad_actions.rs` |
| Hold-Menu gamepad chord to summon the shelf | partial | The HUD has a summon chord for keyboard and pad (`src/model/hud.rs`); the exact hold-duration behaviour was not compared |
| Microphone: permission request, device picker, mute, "Open System Settings" when denied | yes | `src/model/audio.rs`, `src/platform/macos/mac_audio.rs` |
| Audio output device picker | yes | `src/model/audio_ui.rs`, `src/platform/macos/mac_audio.rs` |
| Closing the window on a live session stops it, silently | partial | `src/app.rs` handles close; the "no prompt" rule was not re-verified |
| Window sized to the stream's aspect ratio, full screen keeps aspect-fit | partial | `src/platform/macos/video_host.rs` fits the picture; no windowed aspect lock found |
| Saved window frame and display | yes (new) | `src/model/window.rs`. The Swift shells did not do this |
| No-sleep while streaming | yes | `src/awake.rs`, `src/platform/macos/awake.rs`, `src/platform/linux/wake.rs` |
| Touch input (iOS, iPadOS) | yes | `src/touch_view.rs`, `src/model/touch.rs`. The SwiftUI iOS shell had none |
| Real media on iOS | yes | `apple-mobile/`. The SwiftUI iOS shell ended every launch in a stated failure |
| tvOS remote navigation, Menu opens session controls, End session confirm defaults to Cancel | partial | Couch mode: `src/model/couch.rs`, `couch_ui.rs`. Not run on a device |
| Backgrounding requests teardown (tvOS) | partial | `apple-mobile/src/lib.rs`. Not re-verified |

### Diagnostics, About, settings

| Legacy behaviour | Status | Where in GPUI |
|---|---|---|
| Diagnostics inspector: redacted bundle, expand a section, then Export or Copy (NCR-15) | **no** | The bundle is still built in `core/src/diagnostics.rs`, whose text says what is in it; no screen shows or exports it. The app's own log is not part of it and is not cleaned (#435). **Open gap.** |
| About: client version, protocol pin, media engine, server compatibility advisory | **no** | `core::CLIENT_BUILD_VERSION` and the handshake's `minimum_client_version` / `latest_client_version` are still in core and in `src/fixtures.rs`; there is no About screen. **Open gap.** |
| Settings: theme, A/B swap, full-screen launch, audio | yes | Account route sections, `src/model/account_ui.rs` |
| Input trace toggle | yes | `src/input_trace.rs`, debug builds |
| Accessibility labels, reduce motion, increase contrast | partial | `design.rs`, `glass.rs`, `account_view.rs`; the Swift label gate (`check-accessibility-labels.py`) has no GPUI counterpart. Not re-verified against VoiceOver |
| Deep links, URL schemes | n/a | Neither the legacy shells nor the GPUI app registers any |
| Brand fonts (IBM Plex, Michroma) | n/a | The GPUI design language bundles its own faces: `resources/fonts` |

### Linux GTK shell specifics

| Legacy behaviour | Status | Where in GPUI |
|---|---|---|
| Headless smoke run (`PHOTON_SMOKE_SECONDS`, `PHOTON_SMOKE_LAUNCH`, codec pinning) | partial | The automation pilot (`src/automation/`) and the offline stack replace the in-app smoke; no equivalent of the decoded-frame evidence run. `docs/evidence` keeps the recorded runs |
| Dev container (`Dockerfile.dev`, `probe-elements.sh`) | no | Deleted with the shell. The Flatpak (`packaging/flatpak/`) and the distrobox in the README are the Linux build routes |
| evdev keycode conversion, `gilrs` gamepad | yes | `src/platform/linux/input.rs`, `gamepad.rs` |
| TLS pinning, proxy-aware control client | yes | Moved into core earlier: `core::control_http` |

## 2. Entitlements rationale

Source: `shells/macos/Resources/QuasarClient.entitlements` at `c882d603`. The GPUI app bundle's
`macos/Photon.entitlements` carries the same single entitlement.

Photon.app is a Developer ID build, hardened runtime, **not sandboxed**. Hardened runtime is
required for notarization.

| Entitlement or choice | Value | Why |
|---|---|---|
| `com.apple.security.device.audio-input` | `true` | The hardened runtime kills a process that opens a capture device without it, before TCC is consulted, sandboxed or not. The microphone path (`osxaudiosrc` into `opusenc` into `rtpopuspay`) needs it. User consent is separate and comes from `NSMicrophoneUsageDescription` |
| `com.apple.security.app-sandbox` | absent | Correct for Developer ID. The Mac App Store requires it; a Developer ID build must not carry it unless it is really sandboxed, because the sandbox then breaks unconstrained network I/O without further network entitlements |
| `com.apple.security.network.client` / `.server` | absent | These are sandbox entitlements and do nothing outside the sandbox. Unsandboxed hardened-runtime apps may open any POSIX socket, including the UDP sockets ICE uses, with no entitlement |
| `com.apple.security.cs.disable-library-validation` | absent | Library validation stays on. The packaging script signs the executable and every bundled library inside-out with the same identity, so the broad exception is unnecessary |
| JIT, `allow-unsigned-executable-memory`, `allow-dyld-environment-variables` | absent | Neither media engine needs them; GStreamer is plain native code |

A reviewer questioning UDP access should confirm the app is unsandboxed (no
`com.apple.security.app-sandbox`): unsandboxed apps need no network entitlements.

Related Info.plist choices, kept in `shells/photon/macos/Info.plist`:

- `NSAppTransportSecurity` has only `NSAllowsLocalNetworking`, never `NSAllowsArbitraryLoads`.
  Bare IP literals are exempt from ATS already; the key adds plain HTTP to unqualified and `.local`
  host names. HTTPS stays under normal ATS, and certificate trust is the app's own pinning. A
  plain-HTTP server on a fully qualified public name is still refused by ATS, deliberately, since
  the only fix is a global bypass. The app also refuses plain HTTP to any server without its stored
  LAN acknowledgement, whatever the OS allows.
- `NSMicrophoneUsageDescription` is the consent prompt the person reads, so it states what
  happens: the microphone opens only after the session was launched with capture granted and the
  person turns it on, is sent as Opus to the streaming host only, and is never recorded.
- `NSLocalNetworkUsageDescription` is needed on iOS and tvOS (and recent macOS) for LAN access.
- `NSSupportsSuddenTermination` is false so a stream is not silently killed.

Simulator builds of the iOS and tvOS apps link a tiny entitlements file (`application-identifier`
and `keychain-access-groups` set to the app's own id) because the simulator's Keychain refuses an
app with no entitlements (`errSecMissingEntitlement`, -34018). These are in
`apple-mobile/xcode/Support/` and are unchanged.

Release signing, notarization and the secrets they need are described in `docs/macos-signing.md`
(moved from `shells/macos/SIGNING.md`).
