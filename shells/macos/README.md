# shells/macos — Quasar SwiftUI shell (P9-06)

The macOS user-surface client. **Thin by design**: the Rust `core` owns everything
platform-independent — authentication, the library, launch and session lifecycle, recovery,
health, and the whole media pipeline — behind one exported policy object (`FfiPlayer`). This
shell owns what only a platform can: the Keychain, the window and view tree, the `CAMetalLayer`,
the display link, the OS event streams, and the HTTP transport the policy drives.

## Architecture (the shell as an adapter)

```
 ┌─────────────────────────── Swift (this shell) ───────────────────────────┐
 │  LoginView → LibraryView → AppDetailView → PlayView                       │
 │  AppState: dispatches FfiPlayerAction, renders FfiPlayerState             │
 │  PlayerRuntime: owns one FfiPlayer per server, dispatch off the main actor│
 │  PlayerTransport (URLSession): executes ONE core-built request. No URL     │
 │    building, no retry, no status mapping — those are policy.              │
 │  Keychain: bearer token + per-server security policy (never UserDefaults) │
 │  MetalLayerView (NSViewRepresentable) owns a CAMetalLayer                 │
 │  InputCapture / GamepadCapture: NSEvent + GCController → FfiInputEvent    │
 └────────┬──────────────────────┬─────────────────────┬────────────────────┘
          │ dispatch(action)     │ send_input(event)   │ attach_metal_layer
          │ (serial queue)       │ present_tick        │ (opaque pointer)
          ▼                      ▼ (both lock-free)    ▼
 ┌──────────────────────── Rust core (UniFFI) ──────────────────────────────┐
 │  FfiPlayer (ffi_player.rs) → Player (player.rs)                          │
 │    ├ ControlPlane: the one control-plane client, over the shell's        │
 │    │   transport — login, library, launch, poll, reattach, health         │
 │    └ MediaCandidate (media_gstreamer)   : signaling, decode, present,  │
 │        recovery — rendering into the Swift-owned CAMetalLayer             │
 └───────────────────────────────────────────────────────────────────────────┘
```

Frames, PCM, and raw input samples never cross the boundary. Two things do: an immutable
`FfiPlayerState` snapshot and a semantic `FfiPlayerAction` — plus the surface, as an opaque
pointer the policy passes straight to the engine and never reads.

## Layout

- `Package.swift` — SwiftPM app (`QuasarCoreFFI` C module, `QuasarCore` generated Swift bindings,
  `QuasarGamepadMapping`, `GamepadMapperSelfTest`, and `QuasarClient` the app).
- `Generated/` — UniFFI-generated C header + `module.modulemap` (regenerable; committed so the
  package opens in Xcode without first running cargo).
- `Sources/QuasarCore/quasar_client_core.swift` — UniFFI-generated Swift bindings (regenerable).
- `Sources/QuasarClient/` — the app:
  - `Models/` — `Keychain`, `Settings`, `ServerStore`, and the transport: `PlayerTransport`
    (the only HTTP in the shell), `ControlTransport` (URL resolution + the HTTP gate),
    `ServerTrustEvaluator` (certificate pinning), `PlayerRuntime` (owns the `FfiPlayer`).
  - `ViewModels/AppState.swift` — the macOS half of `AppState`: its `Platform` (capability
    probe, launch flags), a convenience `init`, `launchRejection`, and the window-close hook. The
    adapter itself (dispatches `FfiPlayerAction`s, renders `FfiPlayerState`) is shared with iOS
    and lives in `shells/apple-shared` (`QuasarPlayerKit/Models/AppState.swift`). Session
    lifecycle, admission, recovery and health are decided in Rust.
  - `Media/` — `MetalLayerView`, `MediaSessionController` (the surface, the display link, and
    the OS event streams), `InputCapture`, `GamepadCapture`, `DisplayLinkPacer`.
  - `Views/` — `LoginView`, `LibraryView`, `AppDetailView`, `PlayView`, `SettingsView`,
    `SessionOverlays`, `LatencyHUD`.
- `Tests/TransportSecurityTests.swift` — the self-test executable for the shell's pure logic
  (URL validation, the HTTP gate, certificate pinning, modifier tracking). Run it with
  `scripts/check/test-macos-transport-security.sh`; there is no `swift test` target because this
  environment has CommandLineTools, not full Xcode, so `XCTest` is unavailable.

## Regenerating the UniFFI bindings

refactor/apple-shared-dedup: this shell no longer carries its own `Generated/` or
`Sources/QuasarCore/` — it links `shells/apple-shared`'s `QuasarCore` directly (see
`shells/apple-shared/README.md`). Regenerate and package that instead:

```
scripts/build/build-ios-core.sh
```

This builds the Rust staticlib for all three xcframework slices (iOS device, iOS simulator, and a
`gstreamer-macos`-featured `macos-arm64`), runs the crate's own `uniffi-bindgen` against a host
cdylib, and writes `shells/apple-shared/Sources/QuasarCore/quasar_client_core.swift` plus
`shells/apple-shared/Artifacts/QuasarCoreFFI.xcframework`. Add `--check` to verify the committed
bindings match a fresh regeneration without writing anything.

## Type-checking the shell (no Xcode required)

refactor/apple-shared-dedup: `swift build` now performs a real link — `shells/macos/Package.swift`
depends on `shells/apple-shared`'s `QuasarCoreFFI` binary target, which SwiftPM resolves and links
automatically once its xcframework exists (no hand-supplied linker flags for the Rust side
anymore). What `swift build` still cannot find on its own is GStreamer/GLib's own shared libraries
(a static Rust archive carries none of the `-sys` crates' link metadata a `cargo build`-produced
dylib would) and two Apple frameworks nothing else names — see
`scripts/lib/macos-gstreamer-link-flags.sh`. `scripts/check/typecheck-macos-shell.sh` builds the
xcframework first if it is missing, sources that link-flags file, and then does a real
`swift build`:

```
scripts/check/typecheck-macos-shell.sh
```

A green run proves the Swift compiles, links, and the FFI calls match the generated API. For a
runnable, signed bundle, `scripts/dev/dev-app.sh` assembles one the same way.

`dev-app.sh` stages Homebrew's GStreamer. It accepts the pinned version
(`EXPECTED_GSTREAMER_VERSION` in `scripts/build/stage-gstreamer-macos.sh`) or any newer one with the
same major version, with a warning, so a Homebrew upgrade does not block local builds. With a
newer version the stock `applemedia` plugin is staged, because the patched one is built against
the pinned headers. `scripts/release/package-macos.sh` still requires the exact pinned version, so a
release needs the pin itself bumped.

## Building + running in Xcode (operator)

1. Build the xcframework (all three slices) and the shared Swift bindings once:
   ```
   scripts/build/build-ios-core.sh
   ```
2. Open `shells/macos/Package.swift` in Xcode (File ▸ Open). The `QuasarCoreFFI` binary target
   resolves against `shells/apple-shared/Artifacts/QuasarCoreFFI.xcframework` automatically — no
   manual linker flags needed for the Rust side.
3. Xcode still cannot find GStreamer/GLib's own shared libraries or the VideoToolbox/CoreMedia
   frameworks on its own (see the previous section); building from Xcode's own UI needs the same
   flags `scripts/lib/macos-gstreamer-link-flags.sh` computes added to the `Photon` target's
   **Other Linker Flags**, or just build from the CLI, which sources them for you:
   ```
   scripts/check/typecheck-macos-shell.sh
   ```
4. Build & Run (⌘R) once the target resolves.

Or, from the CLI directly (what `scripts/check/typecheck-macos-shell.sh` does, minus its self-tests):
```
source scripts/lib/macos-gstreamer-link-flags.sh
swift build --package-path shells/macos --arch arm64 "${MACOS_GSTREAMER_LINK_ARGS[@]}"
```

> **⚠️ 60 fps needs a `--release` Rust build.** The per-frame CPU YUV→BGRA convert in the
> present path measured **70.9 ms in a debug build vs 4.3 ms in release** (Apple Silicon,
> 1080p) — a debug-linked app tops out around ~14 fps and *looks like* a streaming
> regression. Build the xcframework itself with `scripts/build/build-ios-core.sh --release` when
> judging frame rate; `scripts/dev/dev-app.sh` already does this for you.

## HAND-OFF: what to validate (operator)

Bring up a live session on a rig first (from the repo, the rig skills work directly):
```
qses run --no-browser --keep            # aux-infra;  add --stack=lab-host for the RTX 5090 box
# note the printed SID; `qses stop <SID>` when done (sessions hold encode slots)
```

Then in the app:

1. **Settings → server URL.** Set to `http://192.0.2.8:8080` (aux-infra) or `http://192.0.2.4:18080`
   (lab-host). *Correct:* the value persists across an app relaunch (it's in UserDefaults).
2. **Login.** Enter the rig account email/password. *Correct:* you land on the library; quitting
   and relaunching the app keeps you logged in (token restored from the **Keychain** — verify via
   Keychain Access that an item `com.quasar.client.token` exists and that nothing token-like is in
   `defaults read` for the app).
3. **Browse + search.** The library lists launchable apps; typing in the search box filters by
   name/description. *Correct:* the Quasar bench app appears and filtering works.
4. **Launch with a profile.** Open an app, pick a stream profile (or "Server default"), Launch.
   *Correct:* the play screen shows "Starting your session…", then "Connected / waiting for first
   frame", then the **live video surface** appears (first frame). The Metal surface is the
   Rust-rendered CAMetalLayer.
5. **Play with keyboard + mouse.** Move the mouse, click, type, scroll over the surface.
   *Correct:* the remote app responds (cross-check with `qses logs` / the agent side if needed).
6. **Latency HUD.** Toggle the HUD button. *Correct:* it shows live frames/fps/cadence numbers;
   `g2g p50/p95` read **"unavailable"** unless the bench stream carries a luma timecode overlay
   (honest by design — cadence ≠ glass-to-glass).
7. **Fullscreen** toggles the window to fullscreen and back.
8. **End session** (or Esc). *Correct:* media stops, the control-plane session is `DELETE`d
   (verify with `qses ls` that the SID is gone), and you return to the library.
9. **FSM cases.** To see the non-happy states, launch when no host is online (no-host), when at the
   session quota (quota), or kill the host mid-session (host-lost) — each renders its own overlay.

### What is verified vs. what needs your Xcode run

- **Verified here (compile/type-check):** the Rust media-macos build + clippy (including the real
  `CaMetalLayerSink` Metal render and the `FfiPlayer` policy object), the UniFFI Swift bindings
  regenerate + `swiftc -typecheck`, and **every** app Swift source `swiftc -typecheck`s against the
  bindings + SwiftUI/AppKit/Metal/Security. The default workspace stays green and libwebrtc-free.
- **Needs your Xcode build + run (not doable without full Xcode):** the link against the Rust
  staticlib + libwebrtc, launching the `.app`, and — most importantly — **visual correctness of the
  Metal render** (colors/geometry) and the end-to-end click-through above. The Metal path compiles
  against the real objc2 Metal/QuartzCore APIs but has not been run on a GPU here.

> **Metal render note.** The present path is deliberately shader-free: it CPU-converts each decoded
> YUV frame to BGRA8 (BT.709 limited range), uploads to a `shared`-storage staging texture, blits
> that onto the next drawable, and presents. This minimizes the unsafe Obj-C surface so it compiles
> reliably; a fragment-shader YUV→RGB fast path is a future optimization. If colors look off on
> first run, the likely culprit is the color matrix (full- vs limited-range) in
> `core/src/media_shared/metal_render.rs::write_bgra` — a one-function change.
