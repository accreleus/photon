# ADR-0008: Android client route (GPUI on NativeActivity, GStreamer Android, core transport)

- Status: accepted for the 0.6.9 Android workstream (owner, 2026-12-25: "Android builds going as
  well. should be feature parity to iOS ... Just use simulators for now"; decisions delegated to
  the workstream for the day). Emulator only; no physical device has run any of this.
- Supersedes the "Android is deferred" line of the phase 1 scope and the Compose + UniFFI shell
  the 0.6 client spec assumed for Android (§4.3 "Android (deferred)"; UniFFI has since been
  removed, and ADR-0004 makes GPUI the one UI).

## Context

Photon has one Rust UI on GPUI (ADR-0004) for macOS, Linux, tvOS, iOS/iPadOS and wasm, over a
shared `core`. There was no Android client. The questions were whether the pinned GPUI fork can
draw on Android, how media, transport and input map, and what a distributed build owes its
licences.

## Decision

### 1. UI: the toolkit's `gpui-android`, vendored, on a `NativeActivity`

`pierreaubert/gpui-toolkit` ships `crates/gpui-android` at the `rev` Photon already pins for
`gpui-ios` and `gpui-ui-kit` (`eb292cf`): a `gpui::Platform` over `android-activity`
(`NativeActivity`), an `ANativeWindow` surface rendered by the fork's `gpui_wgpu` (Vulkan; its
OpenGL ES fallback failed on the emulators for Android 9 and 11, #416), cosmic-text over the system fonts, JNI for IME, insets and
system chrome, and a Java
host (`GpuiActivity`). The fork's `gpui` itself has no Android backend; this crate is it.

- Vendor it as `third_party/gpui_android` at the same `rev`, with a `PHOTON.md` delta, exactly as
  `third_party/gpui_ios` is. One `gpui` in the lock stays the rule.
- A new crate `shells/photon/android` (a `cdylib`, `android_main`) mirrors
  `shells/photon/apple-mobile`: it links `photon` with `default-features = false` and runs the
  same app model and screens. A Gradle project beside it packages the APK.
- `shells/photon/src/platform/android` is the platform backend behind a new `cfg(photon_android)`
  set by `build.rs` for `target_os = "android"`. It starts from the stub; every piece it does
  not have is an explicit "not yet" in the backend, per the contract in `platform/mod.rs`.
- `draws_shadows` is false, as on iOS and Linux (the pinned `gpui_wgpu` draws them wrong).

Rejected: a Kotlin/Compose UI (a second UI, against ADR-0004, with no bridge left to core);
writing a backend from winit (the toolkit's exists and already speaks `gpui_wgpu`); moving the
whole `gpui` pin forward to pick up the toolkit's newer Android fixes (a lock change every other
platform would have to re-gate; individual fixes are backported into the vendored copy instead).

### 2. Media: GStreamer Android for transport, NDK MediaCodec to a surface under GPUI

iOS and tvOS run core's GStreamer engine (`gstreamer-macos`): `webrtcbin` + libnice, `vtdec_hw`,
`appsink`, Metal into a host `CAMetalLayer` under GPUI's view; Opus audio through
`osxaudiosink`. Android takes the same engine, with the spec's path B for video:

- GStreamer's official Android binaries, fetched and SHA-256-pinned by a script like
  `fetch-tvos-gstreamer.sh`; a curated plugin set linked into one shared
  `libgstreamer_android.so` by a script of our own (amended 2026-12-27; it was to be `ndk-build`), because
  the check of the APK needs the exact list of what was linked. OpenSSL is the one part built from source,
  so that it can be raised without a new GStreamer. The pin is the newest 1.28.x patch release at the time the fetch
  script lands (1.28.10 when this was amended) and moves on its own schedule; the signature is
  checked once when the hash is pinned.
- Video decode and present, amended 2026-12-25 after reading GStreamer 1.28.6: `androidmedia`'s
  `amcvideodec` cannot render to an application `Surface` (it makes its own `SurfaceTexture`, and
  only when downstream takes GL memory) and sets no low-latency key. The spec's path B is
  therefore the first path, not the fallback: `webrtcbin` keeps transport, jitter and FEC;
  depayloaded, parsed access units leave the pipeline at an `appsink` and go to an NDK
  `AMediaCodec` bound to the `ANativeWindow` of a surface placed under a transparent GPUI
  surface, with the low-latency keys set. This is a new shape for core: the Apple adapter's
  `appsink` sits after `vtdec` and carries decoded frames, and core's video path expects a
  decoder element and probes its source pad, so the Android adapter needs its own arms there
  and in the engine's module, capability and device-list gates (shared files, through the
  0.6.9 lead's gate). This ADR supersedes the spec's §4.3 recommendation of path A for Android;
  the gate figures written there for path A apply to path B unchanged. Path A
  (`amcviddec-*` into `glimagesink`) stays available as a comparison, not as the product path.
  Either path is provisional on the spec's whole gate (§4.3: hardware H.264 and HEVC 1080p60, no
  full-frame CPU copy, decoder-queue-to-render p50 12 ms / p95 25 ms, first frame within 300 ms,
  at most 45 MB for arm64, 16 KB pages; spike P06-003), which needs a device: an emulator shows
  that the path functions, nothing about hardware, latency or vendor decoders.
- Audio out and mic through `openslessink`/`openslessrc` (the 1.28 series ships no AAudio plugin; rechecked at the pinned tag), Opus as
  elsewhere.
- The riskiest unknown is the surface arrangement: a `NativeActivity` owns the window surface and
  the vendored backend reports an opaque window. The first step of the media slice is therefore
  a prototype with no GStreamer in it: `AMediaCodec` decoding a fixture onto a surface under
  GPUI (a `SurfaceView`, or a `SurfaceControl` child where the API level allows), surviving
  surface loss. The download and the engine work follow only when that holds.
- Offline proof of "a played stream" without a server: a debug-only loopback `webrtcbin` peer
  that sends H.264 through `rtph264pay`. The repo's decode fixtures are a few still frames each:
  enough to prove decode, not playback, so the proof needs a longer clip with motion (generated,
  or a small licence-clean fixture). It exercises signalling, ICE, DTLS, SRTP, depay, decode and
  present; it says nothing about NAT, loss or a real host's SDP.
- A new core feature `gstreamer-android`, cfg-gated to `target_os = "android"`. Until it lands
  Android has `NoMediaEngine`; debug builds use core's fake engine (synthetic frames).

Licence consequences (the notices gate applies):

- The selected GStreamer plugins are expected to be LGPL-2.1+; the libraries bundled with them
  carry their own licences and are listed one by one, as `docs/licenses/gstreamer-macos.md` does.
  Android links them as a shared object inside the APK, which Photon's own
  `libphoton_android.so` loads dynamically. A bundled shared object is not the plain "library
  already on the user's system" case of LGPL-2.1 section 6, so the build also ships what the
  static platforms owe: the corresponding source, the build scripts and pin, and relink and
  re-sign instructions (Photon is MIT and its source is public).
- **Decided by the owner, 2026-12-26:** Photon ships GStreamer on Android as one shared
  `libgstreamer_android.so`, with everything the LGPL asks for: the licence texts and notices readable in
  the app, the complete source of exactly these versions, the build scripts and the pin, and instructions
  to rebuild the library, put it into the app and sign it again, tried by someone who did not write them.
  A script opens the finished APK and fails when something is missing or not allowed; no build with
  GStreamer in it leaves the build machine unless that script has passed on that exact file. #374 has the
  whole list. This decision publishes nothing: a release needs the owner's word of its own.
- Excluded from the plugin set, judged by the source files that are compiled into each library and not only
  by the package's licence field: everything GPL or AGPL (x264, x265, a52dec, mpeg2dec, dvdread,
  sid, mpeg2enc, mplex, mpegpsmux, resindvd, cdio, dtsdec, faad, iqa) and libav. The one exception,
  by name, is the parser that GNU Bison generates for libgstreamer: its exception lifts the GPL from it. No software H.264, HEVC or
  AAC codec is shipped; decode is the device's MediaCodec.
- The slice adds: an Android mode of the notices script with its own output (the Android
  targets do NOT join `targets` in `packaging/licenses/about.toml`: that list feeds the notices
  every other platform ships, and Android-only crates must not appear there),
  `docs/licenses/gstreamer-android.md` with the pin, checksum and plugin list, an SBOM from the
  link map with licence texts, in-app notices with relink and re-sign instructions, and an APK
  checker in the shape of `check-macos-bundle-licences.sh`.
- The upstream binaries are built with NDK r29; Photon's Android build started on r27c. Both
  native libraries in the APK use one NDK, so the whole Android build
  (build script and doctor, Gradle, CI, docs) moves to r29 in its own change before anything
  links GStreamer, and 16 KB alignment is checked on the linked library.
- `gpui-android` is ISC (the toolkit's licence), `android-activity`, `ndk`, `jni` are
  MIT/Apache-2.0: all inside the existing allow-list.
  Note, 2026-12-25: part of `gpui-android` derives from `itsbalamurali/gpui-mobile`, which Photon
  takes under Apache-2.0. Photon's copy carries both texts, and so does the APK
  (`scripts/release/mobile_backend_licences.py`). `third_party/gpui_android/PHOTON.md` names the files.
- No APK is published as a release asset under this ADR.

### 3. Transport: core's stacks as they are

- HTTP, WebSocket signalling, WebTransport: `reqwest` 0.12, `tokio-tungstenite`, `wtransport`
  0.7 / `quinn` 0.11 on `rustls` 0.23 + `ring` 0.17. `ring` needs only the NDK's clang, set by
  `cargo-ndk`. Roots are compiled-in `webpki-roots` plus Photon's pins on every platform, so no
  platform verifier and no JNI trust setup (user-installed Android CAs are ignored, as designed).
- WebRTC is GStreamer's `webrtcbin` + libnice, from the Android binaries (§2).
- One known obstacle: core enables `tokio-tungstenite`'s `native-tls` feature (and `native-tls`
  itself in the engine features), which pulls `openssl-sys` on non-Apple Unix. Signalling already
  uses the rustls connector on every platform, so Android only has to not enable `native-tls`,
  through a target-scoped manifest change that leaves every other target's dependency tree as it
  is. That is a shared-manifest change and goes through the 0.6.9 lead's batch gate.

### 4. Input: core's router, fed by the Android backend

- Touch and the on-screen controls are the shared `model::touch` and `touch_view.rs` that iOS
  uses; `gpui-android` already turns `MotionEvent`s into GPUI pointer events.
- Gamepads: the backend reads Android `InputDevice`/`MotionEvent`/`KeyEvent` and hands core
  `GamepadSnapshot`s with a stable `id` per device; numbering (amendment 80) stays in
  `core/src/input_capture.rs` and is not reimplemented. The vendored crate today does not check
  a motion event's source, so joystick moves become touches, and it reports every key handled;
  separating joystick sources and passing the volume keys through is a delta to it.
- Hardware keyboard and mouse: an Android keycode mapping beside the macOS and Linux ones.

### 5. Storage and system pieces

Secrets: Android Keystore (AES-GCM key wrapping a private file) behind core's `SecretVault`; a
private-file vault with a warning until then. Lists and settings: the app's files directory
(`app_dirs` learns Android). Deep links: an intent filter for `photon://launch/`. Wake: a
`FLAG_KEEP_SCREEN_ON` hold behind `WakeAssertion`.

## Parity matrix (iOS/iPadOS feature → Android)

Status words: **works** (seen on the emulator), **built** (compiles, not verified), **missing**.
This is the state when the ADR was written. The present one is the Android column of
[`docs/platform-parity.md`](../platform-parity.md): since 2026-12-27 slices A0 to A4 and most of A6 are in
`integration/0.6.9`. Of A5, the media engine for video and sound is in `integration/0.6.10`; the microphone and
GStreamer's licence notices in the build are missing.

| Feature (iOS/iPadOS) | Android today | Slice |
|---|---|---|
| App starts, sign-in screen renders | missing | A1 |
| Sign-in (server, account, form) | missing | A1, verified against fake-quasar in A4 |
| QR / device pairing sign-in | missing on every platform (API types only) | not an iOS feature yet |
| Library, artwork | missing | A1 (seed), A4 (fake-quasar) |
| Launch, loader steps | missing | A1 (fake engine), A4 (fake-quasar) |
| Play: video | missing | A5 |
| Play: audio | missing | A5 |
| Mic | missing (iOS has none yet either) | A5, after iOS |
| HUD, session menu | missing | A1 (fake engine), A5 (real stream) |
| Recovery (drop, re-attach, ended card) | missing | A6 |
| Settings | missing | A1, persistence A3 |
| Touch, on-screen controls | missing | A2 |
| Gamepads (amendment 80 numbering) | missing | A2 |
| Hardware keyboard / mouse | missing (iOS: not yet) | A2 |
| Secure storage | missing | A3 |
| Wake hold, insets, IME | missing | A3 |
| Deep links (`photon://launch/`) | missing (iOS: none yet; a macOS feature) | A3 |
| Licence notices in the build | missing | A5 |

Slice order: **A0** core cross-compiles for both Android targets + a build-only CI job;
**A1** vendored backend, shell crate, Gradle host, `photon-build.sh android` + `doctor`, the
sign-in screen on the emulator; **A2** input; **A3** storage and system pieces; **A4** the
offline stack (fake-quasar over `adb reverse`): sign-in, library, launch; **A5** media and its
licence work; **A6** lifecycle and recovery.

## Consequences

- Android shares every screen and the app model; a UI change lands once.
- Photon carries a third vendored toolkit crate and its upstream drift. Fixes are offered
  upstream through the owner, never filed directly.
- The x86_64 target is build-only on Apple Silicon (the emulator image is arm64).
- An emulator cannot certify hardware decode, latency, HEVC, or vendor decoders; those wait for
  a device and are listed on the test plan, as is everything that needs a real Quasar server.
