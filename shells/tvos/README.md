# Photon tvOS prototype

Native tvOS 17+ shell around the shared `PlayerRuntime`/Rust policy. The library is
loaded from the authenticated Quasar account. Selecting an app requests a real
session and attaches a UIKit-owned `CAMetalLayer` to the media engine; no sample or
placeholder video is displayed. The engine's existing free-running presentation is
used for this first simulator milestone. Simulator omits scanout callbacks because
its CAMetalDrawable lacks addPresentedHandler; timing is submission-only.

## Build

The short way, which does everything below and launches the app in a simulator with its output
in `build/logs/`:

```sh
scripts/dev/dev-sim.sh tvos
```

The steps it runs:

Install Xcode with the tvOS SDK and Simulator runtime, and
`rustup target add aarch64-apple-tvos aarch64-apple-tvos-sim`. Then build every Apple slice of
the core in one step:

```sh
scripts/build/build-apple-core.sh
```

It fetches the pinned GStreamer tvOS XCFramework into `build/tvos-deps` on first use, runs
`scripts/build/build-ios-core.sh` (which recreates the xcframework and drops any tvOS slice), then adds
the tvOS simulator and device slices with `scripts/build/build-tvos-core.sh`. Rerun it after any Rust
core change: a tvOS slice from an older core would fail UniFFI's checksum check at runtime. Then:

```sh
DEVELOPER_DIR=/Applications/Xcode.app/Contents/Developer xcodebuild \
  -project shells/tvos/Photon.xcodeproj -scheme 'Photon tvOS' \
  -sdk appletvsimulator -destination 'generic/platform=tvOS Simulator' \
  -derivedDataPath build/tvos-shell CODE_SIGNING_ALLOWED=NO build
```

Install `build/tvos-shell/Build/Products/Debug-appletvsimulator/Photon.app` onto a
booted Apple TV simulator with `xcrun simctl install booted`, then launch bundle
`com.quasar.photon.tvos`. Xcode must be selected or set through `DEVELOPER_DIR` for
all `xcrun` commands too.

### Patched applemedia

The official framework's stock `vtdec_hw` holds 16 frames before its first HEVC output (about 267 ms
at 60 fps). `build-apple-core.sh` therefore first runs `scripts/build/build-gstreamer-patched-tvos.sh`,
which cross-builds Photon's patched `applemedia` (the same patches macOS loads; see
`docs/evidence/hevc-decode-latency-2026-09-03.md`) for the device and simulator slices into
`build/tvos-deps/photon-applemedia/`. It needs `brew install meson ninja pkg-config glib`. tvOS cannot
load plugins at runtime, so `build-tvos-core.sh` folds the result into the core's static library and
builds the core with the `tvos-patched-applemedia` Cargo feature, which registers the plugin under a
renamed entry point (`gst_plugin_photonapplemedia_register`) instead of the stock one.

If that build fails, `build-apple-core.sh` warns and links the stock plugin. Pass
`--stock-applemedia` to skip the attempt on purpose. The `photon-gstreamer: runtime=...` line printed
at GStreamer init ends with `applemedia=photon-patched` when the patched plugin is the one loaded
(`applemedia=stock` otherwise).

`scripts/build/build-tvos-core.sh` packages an optimised release build of the Rust core by default. Add
`--debug` for an unoptimised build that also turns on the `debug_assertions`-only autodetect
tracers (`photon-autodetect:` lines and their extra control-plane requests).

For an unsigned device build, run `scripts/build/build-tvos-core.sh --device`, then use
`-sdk appletvos -destination 'generic/platform=tvOS'` with a separate derived-data
path. Installing on a physical Apple TV additionally requires pairing and signing.
A successful device build alone does not verify playback on hardware.

## Connect

Enter the HTTPS control-plane address and sign in. Self-signed servers require an
explicit certificate review; verify the displayed SHA-256 through an independent
trusted channel before accepting it. The chosen server uses the shared Apple server store; its certificate policy and access
token are saved in Keychain. Passwords are never persisted. Expired tokens require
private sign-in again. Sign out forgets the token and suppresses automatic restoration
even if the Keychain delete fails; the login screen offers a deletion retry. Plain HTTP
acknowledgement and a multi-server management screen are not implemented.

For unattended **Debug** simulator verification, use the existing safe
`scripts/dev/rig-dev-login.sh` flow, then export `SIMCTL_CHILD_PHOTON_DEV_API`,
`SIMCTL_CHILD_PHOTON_DEV_TOKEN`, and `SIMCTL_CHILD_PHOTON_DEV_TLS_SHA256` from its
respective `QUASAR_*` variables before `xcrun simctl launch booted
com.quasar.photon.tvos`. Do not copy credentials into logs or this repository.
The certificate must match the supplied independent SHA-256 exactly. Optional
`SIMCTL_CHILD_PHOTON_DEV_APP_ID` selects a real app ID from that user's fetched
library and launches automatically. These dev paths are absent from Release builds.

## Navigation and session controls

Use the remote or controller to focus a library tile, open its details, and choose
Play. Back returns from details to the library. The session overlay starts hidden;
there is no focused End session button over gameplay.

Launch settings offers Codec, Frame rate, and Resolution choices from the server's
available profiles. Manual choices override automatic recommendations with visible
performance warnings, while confirmed decoder support and server access/host checks
remain enforced. Choices are remembered per server, account, and game. Use server
default returns to automatic negotiation. Session controls show both the requested
quality and the stream actually negotiated.

Press remote Back/Menu to open session controls. In Simulator, press controller
Start/Menu: Simulator delivers this button as a momentary pulse. On physical Apple TV,
hold Start/Menu for at least half a second. A short Start/Menu press reaches the game; Options remains
the game's Select button. Resume or Back closes the overlay. End session opens a
confirmation with **Cancel focused by default**; Back cancels that confirmation.

While session controls, details, or the library are open, the controller navigates
the native tvOS interface. Game input is enabled only while the session is playing,
the overlay is hidden, and Photon is active. Opening the overlay or losing focus
releases held game controls through the controller adapter.

## Current limitations

A build that links the stock `applemedia` (see [Patched applemedia](#patched-applemedia)) does not
offer HEVC: the stock decoder holds 16 HEVC frames before showing the first (about 267 ms at 60 fps,
133 ms at 120), so the capability report withholds HEVC and the host sends H.264.
`PHOTON_ALLOW_STOCK_HEVC=1` advertises HEVC anyway, for comparison. Apple TV 4K hardware has no AV1
decoder, so AV1 is never offered.

Controller input is gated to active gameplay; menu handling remains available during
recovery and failure. Real video, audio, and controller gameplay have been confirmed by
the user on Simulator. The subsequent signaling recovery and hold-menu fixes require
a fresh live check. The Simulator
is not evidence of Apple TV hardware decoding, latency, or 1080p60 performance.
Backgrounding requests session teardown. A forced process kill cannot guarantee
server cleanup. End a live session with the on-screen button before terminating.

## Library and controller verification

The library and app detail use existing catalog artwork, with a title fallback when
art is unavailable. Relative artwork URLs are resolved by the shared runtime. Artwork
requests use the shared certificate evaluator and never attach account credentials.

Run `scripts/check/swift-tests.sh tvos-controller-routing` and
`scripts/check/swift-tests.sh tvos-controller-callbacks` for routing and actual callback/timer checks.
The callback test includes repeated state updates while Start/Menu remains held. In a
Debug build, one press/release of a controller button logs its semantic classification
(`menu`, `options`, `home`, or `game-button`), without account or server data. This lets
the user verify which button their controller mode exposes; physical KK3 mapping is
not certified by the writable-profile test.

Photon logs `photon-gstreamer:`/`photon-present:` counters to stderr; capture them with
`xcrun simctl launch --stderr=/absolute/path/playback.log`. Decoded-frame and drawable-submission
counters do not by themselves prove visible content, uninterrupted audio or physical Apple TV
performance; confirm on screen as well.
