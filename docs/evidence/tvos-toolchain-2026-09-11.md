# tvOS prototype toolchain evidence — 2026-09-11

Xcode at `/Applications/Xcode.app` has tvOS 26.5 SDKs. Commands use
`DEVELOPER_DIR=/Applications/Xcode.app/Contents/Developer`, leaving the selected global
Command Line Tools unchanged. `rustup target add aarch64-apple-tvos aarch64-apple-tvos-sim`
succeeded. `xcodebuild -downloadPlatform tvOS` installed tvOS 26.5 (23L470) arm64 Simulator.
Apple TV 4K (3rd generation) at 1080p simulator
`72B5AA3C-3A5B-4152-A16C-E2FF689AF224` booted successfully.

Selected official GStreamer 1.28.6 XCFramework, SHA-256
`48437f2a8f17bc1de40097eec9aedc0d307a30c15d9e996bf75bc07562bd79a5`.
Its Info.plist explicitly includes `tvos-arm64` and
`tvos-arm64_x86_64-simulator`, each containing a static `libGStreamer.a`.
The official [installation documentation](https://gstreamer.freedesktop.org/documentation/installing/for-ios-development.html)
and [download page](https://gstreamer.freedesktop.org/download/) disagree about the first
release supporting tvOS (1.28.1 versus 1.28.6); this task uses the actual 1.28.6 archive,
not that historical assertion. The macOS HEVC reorder patch is not required for this
H.264-only prototype; tvOS decoder behavior still requires actual stream verification.

Reproduction:

```sh
export DEVELOPER_DIR=/Applications/Xcode.app/Contents/Developer
rustup target add aarch64-apple-tvos aarch64-apple-tvos-sim
xcodebuild -downloadPlatform tvOS
scripts/build/fetch-tvos-gstreamer.sh
# Supply initial iOS/macOS archive slices if not already built:
scripts/build/build-ios-core.sh
scripts/build/build-tvos-core.sh
# Optional later device compile (does not install or pair):
# scripts/build/build-tvos-core.sh --device
```

The tvOS build script adds/replaces only its selected tvOS slice and preserves the
existing iOS/macOS slices, headers and bindings. It uses an isolated target directory
and pkg-config descriptors for the upstream monolithic archive. Simulator boot is
verified; this document alone does not claim app playback or real-device performance.

Downloaded archive SHA-256 verified against the pinned official digest. `nm -gU`
confirmed registration symbols for coreelements, app, audioconvert, audioresample,
playback, typefindfunctions, videoparsersbad, opus, applemedia, osxaudio, webrtc, nice,
dtls, srtp, sctp, rtpmanager, and rtp in the tvOS device static archive. This proves
plugin inclusion, not runtime element usability. Simulator compilation was started
with `TVOS_BUILD_ONLY=1 scripts/build/build-tvos-core.sh` to avoid racing the existing
Apple verification script's XCFramework rebuild; see `build/tvos-deps/core-build.log`.

## App and first live session

ARM64 Simulator Rust library and complete tvOS app build passed. Photon installed
and visibly opened at login. User signed in privately, loaded their actual library,
and launched an app; user confirmed audible real audio. H.264 1920×1080 frames
reached `vtdec` and the software-plane Metal path. This Simulator path performs
counted CPU plane copies, so it is not a zero-copy/hardware-decode result.

First run was black: `CAMetalDrawable.addPresentedHandler:` is absent on this
Simulator. The presentation thread failed before committing the first drawable,
while decoding continued. `scripts/verify-tvos-playback.py <stderr-log>` reproduces
the failure from that run (decoded frames present, zero submitted drawables, invalid
selector). Simulator builds now skip the unavailable callback and report submission
rather than scanout timing. Replacement app builds; fixed live playback still awaits
user session stop/relaunch/sign-in. No actual displayed video claim yet.

Required no-flags `scripts/check/check-apple-shells.sh` passed in an isolated copy with the
same core/shared sources before the scanout fix: macOS build/self-tests, binding drift,
shared self-tests, iOS simulator and device builds. The subsequent fix affects the
Simulator presentation branch; focused media checks are recorded separately.

## Fixed Simulator result

User confirmed visible real video, accidentally ended the session, then launched
again and confirmed video a second time. Audio had also been confirmed audible.
The independent log checker passed: highest periodic decoded-frame count1800,
2612 Metal drawable submissions across observed reporting windows, and no invalid
scanout-selector call. These are sampled/cumulative diagnostic values, not a
sustained60fps measurement. Screenshot saved at
`/Users/dev/code/photon-tvos-checkpoints/simulator-live-video.png` shows the
actual streamed Steam Big Picture interface.

Later the session entered reconnecting and exhausted video ICE recovery. The cause
of that later interruption is unverified; the screenshot includes the reconnecting
overlay. This establishes real displayed video and repeated launch, not session
stability. Shared media tests (45) and macOS media-feature Clippy passed after the
scanout fix. No real-device, controller, latency, or hardware-decode certification.

## Before a physical Apple TV smoke test

- Build/package `aarch64-apple-tvos` with `scripts/build/build-tvos-core.sh --device`, then
  build Xcode target against `appletvos`. The target and GStreamer device archive
  exist, but the device compilation has not been run.
- Select the user's signing team/provisioning and pair their Apple TV in Xcode.
  No signing account configuration or device install was performed here.
- Device selects `vtdec_hw`, unlike Simulator's software-permitted `vtdec`; verify
  actual hardware decode, native-surface handling, audio, and lifecycle there.

GameController forwarding remains absent: video smoke testing is possible before
it, interactive game testing needs it. Protect End session against accidental
selection, retain server/trust/token through existing secure stores, and validate
reconnect/suspend/teardown before routine use. No server changes are required by
this port.

## Controller and minimal HUD increment

Added one extended GameController adapter using the exact existing macOS
`GamepadMapper.swift` source. Native UIKit focus handles login, library, detail,
and session controls; GCEventViewController isolates gameplay from UI navigation.
Remote Back or held controller Start/Menu opens controls. Short Start/Menu and
Options retain their game meanings. HUD defaults hidden; Resume is initially
focused, End requires a separate confirmation initially focused on Cancel.
Routing sends neutral on loss of game ownership/disconnect and waits for neutral
before resuming, preventing Launch/Resume selection from leaking into the game.
Siri Remote microgamepad Back is also handled while controller UI events are gated.

`scripts/test-tvos-controller-routing.sh` passes the routing/hold/release/W3C tests.
Full tvOS Simulator app builds; installed and launched for interactive verification.
This is implemented support, not a physical-controller test result. No device
build/install or additional server changes performed.
