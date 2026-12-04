# Photon native-client architecture options

- **Status:** decision research, 2026-09-02
- **Decision owner:** Photon / Quasar maintainers
- **Scope:** player-only clients for macOS, Linux, iOS/iPadOS, tvOS, Android/Android TV, and Windows
- **Priority order:** macOS → Linux → iOS/iPadOS → tvOS → Android → Windows
- **Optimization order:** lowest sustained interaction latency and highest presentation quality first; maintenance cost second

## Executive decision

Do not select Flutter, React Native, Kotlin Multiplatform, SwiftUI, or another UI toolkit as the client architecture. The critical architecture is the receive path:

```text
Quasar control/signaling
        │
        ▼
shared session + protocol state
        │
        ▼
WebRTC/RTP receive ──► hardware decode ──► native GPU surface/display
        │                                      ▲
        └──── input DataChannel ◄──── native input capture
```

The best current **hypothesis**, to be accepted only after the spikes in this document, is:

1. A shared Rust library owns Quasar API types, authentication, signaling, session state, retry/cancellation, input serialization, capability reporting, and telemetry.
2. GStreamer `webrtcbin` is the first media-engine candidate because it matches Quasar's GStreamer sender, exposes answerer/data-channel/stats APIs, has official binaries for every named target, and can connect to each platform's hardware decoder. It must not be accepted merely because the server also uses it.
3. Decoded frames stay inside platform media/GPU memory. The UI/FFI boundary carries commands, state, telemetry, and a native surface handle—never decoded pixels or per-frame PCM.
4. Thin native shells own lifecycle, permissions, windows/focus, controller/keyboard/mouse/touch/remote capture, and platform presentation: SwiftUI plus AppKit/UIKit on Apple platforms, a small Linux shell using GTK4 or SDL3, Compose/View on Android, and WinUI or SDL3 on Windows.
5. Keep the media engine behind a narrow internal interface. Run an exact-protocol GStreamer-versus-libwebrtc bake-off on macOS before committing the media implementation. If GStreamer loses on p95 latency, recovery, or a copy-free hardware path, use libwebrtc as a C++ media island while retaining the Rust protocol/session core.

This is deliberately a **conditional recommendation**, not a restatement of the stale Photon design. Current GStreamer `webrtcbin` defaults its jitter-buffer `latency` to 200 ms; an untuned implementation would be categorically unsuitable for Quasar. The property is writable, but only device measurements can establish a safe lower bound ([official `webrtcbin` reference](https://gstreamer.freedesktop.org/documentation/webrtc/)). Likewise, a decoder advertising hardware acceleration is not proof that the complete decode-to-display path avoids a CPU copy.

Do not build six polished shells first. Build one instrumented macOS vertical slice, validate the same media seam on Linux, and only then productize the Apple mobile/TV shells.

## What the current Quasar contract requires

This report inspected Quasar at [`471b6c59348a23bfc4cc70d65a05345d3ad4f8e9`](https://github.com/accreleus/quasar/tree/471b6c59348a23bfc4cc70d65a05345d3ad4f8e9) and the Photon-pinned protocol at [`14bc4283af0e7ce15e8089de7353d97a5574c069`](https://github.com/accreleus/quasar-protocol/tree/14bc4283af0e7ce15e8089de7353d97a5574c069). The local protocol submodule and Quasar's protocol copy were byte-identical at review time.

Interoperability is not generic “WebRTC support.” A client must implement these Quasar-specific rules:

- The host is the offerer; Photon is the answerer. Authenticated signaling uses a short-lived, single-use token over the control-plane WebSocket. Reattach and per-peer-connection ICE restart are defined recovery paths ([signaling contract](https://github.com/accreleus/quasar-protocol/blob/14bc4283af0e7ce15e8089de7353d97a5574c069/signaling.md)).
- ICE servers arrive in the launch/signaling coordinates before peer-connection construction, not as later signaling messages ([control API](https://github.com/accreleus/quasar-protocol/blob/14bc4283af0e7ce15e8089de7353d97a5574c069/control-api.md)).
- A normal session has two independent peer connections. The video peer connection carries video and the host-created, reliable, ordered `input` DataChannel. The audio peer connection carries host-to-client Opus and, when offered, a client-to-host Opus microphone m-line. An audio-disabled session has only the video peer connection ([signaling contract](https://github.com/accreleus/quasar-protocol/blob/14bc4283af0e7ce15e8089de7353d97a5574c069/signaling.md)).
- Application swap does not renegotiate. The client keeps the same peer connections, tracks, and DataChannel while the pixels change behind the server encoder ([signaling contract](https://github.com/accreleus/quasar-protocol/blob/14bc4283af0e7ce15e8089de7353d97a5574c069/signaling.md)).
- Input is JSON over the `input` DataChannel: relative and absolute pointer motion, mouse buttons and scroll, Linux evdev keyboard codes, W3C Standard Gamepad state, plus latency ping/pong. Relative mouse samples can carry sequence and client-clock instrumentation ([input contract](https://github.com/accreleus/quasar-protocol/blob/14bc4283af0e7ce15e8089de7353d97a5574c069/input.md)).
- The server has RTP chains for H.264, HEVC, and AV1 and uses separate GStreamer `webrtcbin` instances for video and audio. Opus is configured for a low-delay path, and the microphone is a receive branch on the audio peer connection ([codec chain](https://github.com/accreleus/quasar/blob/471b6c59348a23bfc4cc70d65a05345d3ad4f8e9/node-agent/src/session/pipeline/codec_chain.rs), [WebRTC implementation](https://github.com/accreleus/quasar/blob/471b6c59348a23bfc4cc70d65a05345d3ad4f8e9/node-agent/src/session/pipeline/webrtc.rs), [audio branch](https://github.com/accreleus/quasar/blob/471b6c59348a23bfc4cc70d65a05345d3ad4f8e9/node-agent/src/session/pipeline/audio_branch.rs), [microphone branch](https://github.com/accreleus/quasar/blob/471b6c59348a23bfc4cc70d65a05345d3ad4f8e9/node-agent/src/session/pipeline/mic_branch.rs)).
- Native clients report capabilities, decode/presentation health, jitter depth, and latency through the existing device endpoint ([native-client report contract](https://github.com/accreleus/quasar-protocol/blob/14bc4283af0e7ce15e8089de7353d97a5574c069/native-client.md)).

### Contract documentation drift to resolve before implementation

The current protocol repository contains a material inconsistency. `native-client.md` describes HEVC and AV1 as placeholders and says only H.264 is launchable, while newer control-plane and node-agent sources contain live H.264/HEVC/AV1 codec selection and RTP chains. That may reflect deployment policy rather than wire capability, but the client must not guess.

Before freezing Photon codec negotiation, capture the offers from both current test rigs for every launchable profile and reconcile the normative documentation. Treat the received SDP and deployed server behavior as evidence, not as permission to silently broaden a frozen contract.

## Recommended module boundaries

The design should share policy and state, not force every platform through the same presentation abstraction.

| Module | Owns | Must not own |
|---|---|---|
| `photon-core` (Rust) | API/auth, launch, signaling messages, session FSM, retry/backoff/cancellation, immutable client state, input wire encoding, capability schema, metrics aggregation | UI objects, decoded frames, audio buffers, OS event loops |
| `photon-media` (first candidate: Rust + GStreamer) | Two peer connections, SDP/ICE, RTP receive, DataChannel, jitter policy, track routing, stats, decoder selection, audio pipeline | Product navigation, credentials, platform permissions |
| Platform presentation adapter | Native surface, hardware-frame import, color/HDR metadata, display pacing, fullscreen, refresh/VRR observations | Signaling or session policy |
| Platform input adapter | Keyboard/mouse/controller/touch/remote/microphone capture, focus and permission rules, local overlay gestures | Quasar JSON shapes or reconnect policy |
| Native shell | Server/session selection, connection state, errors, settings, accessibility, store lifecycle | Media buffer manipulation |
| Headless harness | Exact signaling, scripted input, decode/present counters, network impairment and long-run gates | Product UI |

The media interface should describe lifecycle and observability, for example `prepare(surface, capabilities)`, `apply_offer(pc, sdp)`, `add_ice(pc, candidate)`, `send_input(bytes)`, `replace_microphone(source)`, `stats()`, and `stop()`. It should not expose a callback containing RGBA frames. A `PresentedFrame` event should contain timestamps and counters, not image bytes.

Use UniFFI only where its generated Swift/Kotlin object model is useful for low-rate commands and state. UniFFI officially generates Swift and Kotlin bindings but does not package or ship the native library; release integration remains Photon’s responsibility ([UniFFI manual](https://mozilla.github.io/uniffi-rs/latest/)). Keep a small stable C ABI available for media-surface attachment and desktop integration. Rust supports tvOS as a tier-2 target without host tools, so CI must build it even though Rust does not guarantee it on every change ([Rust tvOS target documentation](https://doc.rust-lang.org/rustc/platform-support/apple-tvos.html)).

## Media-engine decision

### Candidate A — GStreamer `webrtcbin` with platform hardware presentation

**Why it leads the first spike**

- `webrtcbin` implements the majority of the W3C PeerConnection model and exposes SDP offer/answer, ICE, data channels, and stats—the exact primitives Quasar needs ([official reference](https://gstreamer.freedesktop.org/documentation/webrtc/)).
- Quasar's sender is itself built from GStreamer RTP elements and `webrtcbin`, reducing ambiguity when comparing caps, payloaders, extension maps, and GStreamer-specific failure logs. This is an interoperability advantage, not evidence of client latency.
- GStreamer supports all named targets through official SDKs/binaries or Linux distribution packages. GStreamer 1.28 introduced an Apple XCFramework covering iOS and tvOS device and simulator architectures ([platform installation matrix](https://gstreamer.freedesktop.org/documentation/installing/index.html), [Apple development guide](https://gstreamer.freedesktop.org/documentation/installing/for-ios-development.html), [downloads](https://gstreamer.freedesktop.org/download/)).
- Its hardware-decode plugins cover Apple VideoToolbox, Android MediaCodec, Windows D3D11, Linux VA-API/AMF/NVDEC, and Vulkan Video ([hardware decoding tutorial](https://gstreamer.freedesktop.org/documentation/tutorials/playback/hardware-accelerated-video-decoding.html)). Platform-memory caps exist for D3D11 and VA decoders rather than requiring system-memory frames ([D3D11 plugin](https://gstreamer.freedesktop.org/documentation/d3d11/), [D3D11 H.264 decoder](https://gstreamer.freedesktop.org/documentation/d3d11/d3d11h264dec.html), [VA H.264 decoder](https://gstreamer.freedesktop.org/documentation/va/vah264dec.html)). Apple plugins include VideoToolbox decoders and an AVSampleBufferDisplayLayer sink ([Apple media plugin](https://gstreamer.freedesktop.org/documentation/applemedia/index.html)).
- Maintained Rust bindings include `gstreamer-webrtc`, allowing the media graph and the shared state engine to use one ownership/concurrency model ([Rust API](https://gstreamer.freedesktop.org/documentation/rust/stable/latest/docs/gstreamer_webrtc/)).

**Risks that can reject it**

- `webrtcbin`'s 200 ms jitter-buffer default is wrong for interactive streaming. Lower settings trade latency against burst resilience and must be profiled under realistic Wi-Fi and induced loss ([official reference](https://gstreamer.freedesktop.org/documentation/webrtc/)).
- A caps feature such as `VAMemory` or `D3D11Memory` demonstrates a possible GPU-memory path, not that Photon negotiated it end-to-end. One accidental `videoconvert`, `appsink` map, format mismatch, or UI texture upload can reintroduce copies.
- Apple/tvOS XCFramework packaging is new relative to the mature desktop packages. Static linking is the only Apple mobile deployment mode described by GStreamer, so plugin selection and every App Store artifact need reproducible builds and license notices ([deployment guide](https://gstreamer.freedesktop.org/documentation/deploying/index.html), [Apple development guide](https://gstreamer.freedesktop.org/documentation/installing/for-ios-development.html)).
- GStreamer is a broad multimedia framework with a substantial plugin/configuration surface. Pipeline ownership, thread teardown, and bus/error handling need a disciplined wrapper.
- GStreamer core and its official plugin modules are LGPL, but plugins and external codec libraries have independent terms and possible patent obligations. The product must ship an audited, minimal plugin manifest rather than copying an unrestricted SDK bundle ([GStreamer licensing FAQ](https://gstreamer.freedesktop.org/documentation/frequently-asked-questions/licensing.html)).

**Likely shape if it wins**

- macOS/iOS/iPadOS/tvOS: `webrtcbin`/RTP depayloading → VideoToolbox-backed decode → CVPixelBuffer/IOSurface → Metal or AVSampleBufferDisplayLayer. Apple's APIs provide direct VideoToolbox decompression and a Core Video–to–Metal texture cache; actual copy behavior still has to be instrumented ([VideoToolbox](https://developer.apple.com/documentation/videotoolbox), [hardware decoder property](https://developer.apple.com/documentation/videotoolbox/kvtdecompressionpropertykey_usinghardwareacceleratedvideodecoder), [CVMetalTextureCache](https://developer.apple.com/documentation/CoreVideo/cvmetaltexturecache-q3j)).
- Linux: `webrtcbin` → decoder selected from VA/NVDEC/Vulkan capabilities → DMABuf/VA/Vulkan-compatible sink under native Wayland, with X11 as a separately tested fallback. Do not allow silent software decode for certified profiles.
- Android: `webrtcbin` → MediaCodec configured to a `Surface`; request and verify low-latency mode where available. Android exposes `PARAMETER_KEY_LOW_LATENCY` and codec `FEATURE_LowLatency`, but hardware classification is vendor reported, so runtime conformance is required ([MediaCodec](https://developer.android.com/reference/android/media/MediaCodec), [codec capabilities](https://developer.android.com/reference/android/media/MediaCodecInfo.CodecCapabilities), [codec information](https://developer.android.com/reference/android/media/MediaCodecInfo)).
- Windows: `webrtcbin` → D3D11 decoder memory → D3D11 swap chain. Windows Media Foundation’s native D3D11 decoding path likewise shares devices through a DXGI device manager and provides a useful reference path for the fallback adapter ([Microsoft D3D11 decode guidance](https://learn.microsoft.com/en-us/windows/win32/medfound/supporting-direct3d-11-video-decoding-in-media-foundation)).

### Candidate B — libwebrtc media island

libwebrtc is the required comparator, not an automatic answer.

**Strengths**

- It is the Chromium WebRTC implementation, including mature congestion, jitter, loss recovery, SCTP DataChannel, A/V, ICE, and stats behavior.
- Its Android API includes a hardware decoder factory that can use shared EGL contexts and surface textures, and PeerConnectionFactory accepts a custom decoder factory ([Android hardware decoder factory](https://webrtc.googlesource.com/src/+/refs/heads/main/sdk/android/api/org/webrtc/HardwareVideoDecoderFactory.java), [factory API](https://webrtc.googlesource.com/src/+/refs/heads/main/sdk/android/api/org/webrtc/PeerConnectionFactory.java)).
- Third-party LiveKit builds demonstrate a viable tvOS XCFramework, which closes a gap in upstream's named native targets ([LiveKit WebRTC XCFramework](https://github.com/livekit/webrtc-xcframework)).

**Costs and risks**

- Upstream documents native support for Windows, macOS, Linux, Android, and iOS—not tvOS. Its build flow requires Chromium `depot_tools` and a large source checkout ([native development guide](https://webrtc.googlesource.com/src/+/main/docs/native-code/development/)). The official iOS guide cites roughly 6 GB and the Android guide roughly 16 GB, with Android builds supported from Linux ([iOS build guide](https://webrtc.googlesource.com/src/+/main/docs/native-code/ios/README.md), [Android build guide](https://webrtc.googlesource.com/src/+/main/docs/native-code/android/README.md)).
- tvOS therefore depends on a maintained downstream build or Photon-owned patches. LiveKit's XCFramework currently documents tvOS 17 as its minimum, which may be an unacceptable support floor ([LiveKit WebRTC XCFramework](https://github.com/livekit/webrtc-xcframework)).
- The low-level C++ decoder-factory API states that it is under development and may change. A broad hand-written Rust binding around internal libwebrtc classes would create high upgrade risk ([`VideoDecoderFactory` header](https://webrtc.googlesource.com/src/+/refs/heads/main/api/video_codecs/video_decoder_factory.h)).
- LiveKit's Rust SDK lists Windows, macOS, Linux, iOS, and Android but not tvOS. LiveKit Swift supports tvOS, but the LiveKit SDK signaling protocol is not Quasar signaling. Adopting that SDK wholesale would solve the wrong session model ([LiveKit Rust SDKs](https://github.com/livekit/rust-sdks), [LiveKit Swift SDK](https://github.com/livekit/client-sdk-swift)).

**Recommended integration if it wins**

Keep libwebrtc in C++ and wrap a small Quasar-specific media facade. Rust continues to own pure protocol/session state. On Apple and Android, use the platform SDK surfaces/factories where they give a maintained hardware path. Do not attempt to send decoded `VideoFrame` objects through UniFFI. Pin a reproducible libwebrtc revision, produce signed per-target artifacts in CI, and make upstream refresh a scheduled engineering task.

### Candidate C — fully platform-native WebRTC/media stacks

This means native Apple WebRTC + VideoToolbox, native Android WebRTC + MediaCodec, and independently selected Linux/Windows stacks.

It can produce the best platform-specific result and is the benchmark oracle for surface integration. It also duplicates negotiation edge cases, recovery, stats normalization, and media lifecycle across at least four implementation families. tvOS still depends on a downstream WebRTC framework, and Linux has no comparable OS-native PeerConnection stack.

Use native APIs inside presentation/input adapters and as a targeted benchmark, not as six unrelated clients, unless both shared media candidates fail their latency gates.

### Candidate D — custom RTP/QUIC/WebTransport transport

Do not choose this for the first client. It cannot interoperate with the current offer/answer, ICE, DTLS-SRTP, SCTP DataChannel, and two-peer-connection contract without changing the server. It is valid future research only after a conforming client exists and measurements show WebRTC itself is the limiting component.

## Implementation-family comparison

The table evaluates the complete product family, not whether a toolkit can draw a settings screen.

| Family | Named-platform coverage | Streaming hot path | FFI/release burden | Assessment |
|---|---|---|---|---|
| Shared Rust protocol/session core + GStreamer media + native shells | All named targets are plausible; tvOS requires current Apple XCFramework validation | Potentially shared WebRTC/RTP with platform-memory decode/present | Medium: Rust targets, GStreamer packaging, small shell bindings | **Preferred hypothesis.** Best alignment with Quasar and platform order if latency/zero-copy spikes pass |
| Shared Rust core + C++ libwebrtc media + native shells | Strong on five targets; tvOS is downstream | Mature WebRTC, platform decoder factories; custom surface work remains | High: Chromium-scale dependency plus Rust/C++/Swift/Kotlin boundaries | **Fallback / comparator.** Choose on measured tail latency or recovery, not reputation |
| Shared C++ everything + native shells | Technically broad, including SDL/platform APIs | Direct libwebrtc/native API access | High memory-safety and ownership burden; CMake/Xcode/Gradle/MSVC matrix | Viable if libwebrtc wins, but a full C++ domain core has no demonstrated advantage over a small C++ media island |
| Fully platform-native clients | Excellent per-platform | Maximum control and best benchmark potential | Very high duplicated state, protocol, recovery, tests, and fixes | Use for adapters and reference implementations, not six independent products |
| Kotlin Multiplatform + native media | Android/iOS/desktop are viable; tvOS is beta/tier-2 and Windows MinGW tier-3 | Media remains C/native on every platform | High once Swift/tvOS, Linux, and Windows adapters are included | Not optimal for Apple-first plus Linux-second; adds a second shared runtime without sharing media |
| Flutter + native media plugins | Officially Android/iOS/Windows/macOS/Linux; no official tvOS | Must remain in native platform views/textures | Medium-high plugin/fork and engine upgrade work | Good app-shell productivity, weak fit for tvOS and latency-first surface ownership |
| React Native + native media modules | Core targets Android/iOS; all others are out-of-tree ports/forks | Must remain native; JSI only improves the bridge | Highest target fragmentation | Reject as the product foundation |

### Kotlin Multiplatform

Kotlin/Native can target Linux and tvOS, but Kotlin's target tiers place tvOS and Linux in tier 2 and Windows MinGW in tier 3; tier 3 is not tested in CI. Compose Multiplatform's documented UI targets include Android, iOS, desktop, and web, but not tvOS ([Kotlin/Native target tiers](https://kotlinlang.org/docs/native-target-support.html), [KMP platform stability](https://kotlinlang.org/docs/multiplatform/supported-platforms.html), [Compose compatibility](https://kotlinlang.org/docs/multiplatform/compose-compatibility-and-versioning.html)).

KMP can be reconsidered if Android becomes the dominant engineering center. For the declared Apple-first/Linux-second order it does not reduce the hard work: WebRTC, VideoToolbox/Metal, Linux GPU memory, and TV input all remain native.

### Flutter

Flutter's official deployment matrix covers Android, iOS, Windows, macOS, Linux, and web, but not tvOS ([supported platforms](https://docs.flutter.dev/reference/supported-platforms)). Its native FFI and plugins are capable, but the stream surface still needs a native implementation ([native binding guide](https://docs.flutter.dev/platform-integration/bind-native-code), [plugin guide](https://docs.flutter.dev/packages-and-plugins/developing-packages)). On Android, Flutter documents composition trade-offs for platform views, including FPS effects and texture-layer copying/composition considerations ([platform-view guide](https://docs.flutter.dev/platform-integration/android/platform-views)). This does not prove Flutter must be slow; it means the critical surface path is an extra engine boundary that Photon does not need.

For a player-only client with little administrative UI, Flutter's main advantage—one shared application UI—does not outweigh a tvOS fork and native media plugins on every target.

### React Native

React Native's core setup targets Android and iOS. The project documents macOS, Windows, tvOS, and Skia-based desktop ports as out-of-tree platforms, and the tvOS implementation is a full fork ([core setup](https://reactnative.dev/docs/set-up-your-environment), [out-of-tree platforms](https://reactnative.dev/docs/next/out-of-tree-platforms), [react-native-tvos](https://github.com/react-native-tvos/react-native-tvos)). The new architecture's JSI removes old bridge serialization costs, but does not provide a portable WebRTC hardware presentation path ([new architecture](https://reactnative.dev/architecture/landing-page)). This is avoidable platform and release fragmentation.

### Native shells

Native shells duplicate a small amount of player UI, but they give direct control of display surfaces, lifecycle, permissions, focus, TV conventions, accessibility, and input capture. That is a favorable trade for this player-only scope. The shared core should expose a compact state/action model so the shells render the same behavior without duplicating connection policy.

## Platform plan

### 1. macOS — reference implementation

- Shell: SwiftUI for navigation/state plus an AppKit-backed stream view.
- Presentation: compare a VideoToolbox/CVPixelBuffer/Metal path against the lowest-copy GStreamer Apple sink path. Confirm hardware use with the VideoToolbox property and observe CPU mappings/uploads, not just decoder name.
- Pacing: drive presentation from display timing; measure queue depth, present interval variance, and stale-frame drops at 60/120 Hz. Never let a UI render loop pull frames through CPU memory.
- Input: native keyboard/mouse/controller capture. Apple's Game Controller framework supports multiple controllers and keyboard/mouse profiles ([GCController](https://developer.apple.com/documentation/GameController/GCController)). SDL3 is a reasonable input-normalization spike because it exposes raw relative mouse via Game Controller on current macOS, but it should not own the Cocoa UI ([SDL macOS notes](https://wiki.libsdl.org/SDL3/README-macos)).
- Audio: Opus receive with a deliberately bounded audio queue; microphone capture only when the offer includes the m-line and launch permission permits it.

### 2. Linux — portability proof, not a later port

- Shell: start with a small GTK4/libadwaita or SDL3 shell. GTK gives desktop integration; SDL3 gives proven window/input/controller primitives. Keep either replaceable.
- Presentation matrix: AMD and Intel VA-API, NVIDIA NVDEC/Vulkan; Wayland native first and X11 as an explicit second target. Record negotiated memory caps and fail certification if the path maps frames into CPU memory.
- Packaging matrix: at minimum Flatpak plus one unpackaged developer build. Codec availability and GPU drivers differ between distro/runtime combinations; Moonlight's official support material shows that package format and Wayland/X11 selection materially affect acceleration ([Moonlight decode troubleshooting](https://github.com/moonlight-stream/moonlight-docs/wiki/Fixing-Hardware-Decoding-Problems)).
- Input: SDL3 is attractive as the normalizer for keyboard, relative pointer, and controller IDs, but SDL says less-common platforms are not tested continuously. Keep Linux-specific focus/pointer-lock behavior under integration tests ([SDL platforms](https://wiki.libsdl.org/SDL3/README-platforms)).

### 3. iOS and iPadOS

- Reuse the Apple media adapter and shared core, with UIKit/SwiftUI lifecycle and an iOS-native stream view.
- Direct touch is not mouse emulation by default. Define explicit modes: absolute touchpad, direct absolute pointer, on-screen controls, and gesture escape overlay. Convert only at the input adapter to Quasar's normalized absolute coordinates/W3C pad layout.
- Validate Bluetooth controllers, keyboard/mouse on iPad, orientation, safe areas, thermal throttling, and audio-session interruptions on devices—not only simulators.

### 4. tvOS

- Reuse Apple media artifacts only after a real-device build proves WebRTC, VideoToolbox, audio, and controller behavior. Simulator success is insufficient.
- The UI is focus- and remote-driven. Apple's `GCEventViewController` documents that controller events can be delivered either through controller profiles or the responder chain, not both simultaneously; Photon must make that ownership explicit ([GCEventViewController](https://developer.apple.com/documentation/gamecontroller/gceventviewcontroller)).
- Establish the minimum tvOS version from hardware/library evidence. Do not inherit LiveKit's tvOS 17 floor unless libwebrtc wins and that downstream artifact is selected.

### 5. Android and Android TV

- Shell: Compose for menus around a native `SurfaceView`/`Surface`; the media surface is not a Compose bitmap.
- Decode: configure MediaCodec directly to the surface, request low-latency operation when supported, and record the actual codec, feature flags, output cadence, and thermals. Vendor capability flags require runtime certification.
- Pacing: Android's frame-pacing documentation warns that queue stuffing adds frame and input latency; use presentation timestamps/fences and keep the decode queue bounded ([Android frame pacing](https://developer.android.com/games/sdk/frame-pacing)).
- Input: Android's controller APIs expose key and motion events, including historical axis values that can prevent loss between polls ([game-controller input](https://developer.android.com/games/sdk/game-controller/controller-input)). Android TV additionally requires D-pad focus behavior ([TV navigation](https://developer.android.com/training/tv/get-started/navigation)). Use AAudio performance mode/callbacks for a native low-latency output adapter if GStreamer audio cannot meet the gate ([AAudio](https://developer.android.com/ndk/guides/audio/aaudio/aaudio)).

### 6. Windows

- Keep Windows last as requested, but build the shared Rust/core target in CI from the beginning to prevent accidental portability loss.
- Presentation: D3D11 memory to a D3D11 swap chain; use Media Foundation D3D11 as the native fallback/benchmark.
- Input: Raw Input provides buffered high-rate mouse/keyboard reads; Microsoft explicitly describes buffering as useful for high-frequency devices ([Raw Input](https://learn.microsoft.com/en-us/windows/win32/inputdev/about-raw-input)). GameInput unifies keyboard, mouse, gamepad, and other devices on a common timestamp basis and is distributed for Windows 10+ through NuGet ([GameInput overview](https://learn.microsoft.com/en-us/gaming/gdk/docs/features/common/input/overviews/input-overview)).

## Existing foundations and prior art

### Moonfin-Core

Moonfin-Core at [`294513a2037ee91a9902b38ee4c93179db48c915`](https://github.com/Moonfin-Client/Moonfin-Core/tree/294513a2037ee91a9902b38ee4c93179db48c915) is useful product prior art, but not a Quasar streaming foundation.

Its architecture is a shared Flutter/Dart application with platform-specific playback backends: Aether on Apple platforms, Android Media3 with mpv fallback, libmpv on Windows/Linux, HTML on web, and AVPlay on Tizen ([platform matrix](https://github.com/Moonfin-Client/Moonfin-Core/blob/294513a2037ee91a9902b38ee4c93179db48c915/README.md#L19-L54), [backend registration](https://github.com/Moonfin-Client/Moonfin-Core/blob/294513a2037ee91a9902b38ee4c93179db48c915/lib/di/modules/playback_module.dart#L272-L323), [runtime selection](https://github.com/Moonfin-Client/Moonfin-Core/blob/294513a2037ee91a9902b38ee4c93179db48c915/lib/di/modules/playback_module.dart#L405-L448)). The abstraction is URL/VOD-player oriented, not an answerer with dual PeerConnections and a DataChannel ([`PlayerBackend`](https://github.com/Moonfin-Client/Moonfin-Core/blob/294513a2037ee91a9902b38ee4c93179db48c915/packages/playback_core/lib/src/player_backend.dart#L50-L140)). There is no playback WebRTC transport.

The transferable lessons are:

- Select platform media backends by measured capability rather than pretending one decoder fits all.
- Keep the UI-facing video view deliberately small. Moonfin's Android Media3 path uses native `SurfaceView`/`TextureView` presentation and its Apple Aether view is a thin native control surface ([Android native view](https://github.com/Moonfin-Client/Moonfin-Core/blob/294513a2037ee91a9902b38ee4c93179db48c915/packages/moonfin_native_video/android/src/main/kotlin/org/moonfin/nativevideo/Media3VideoView.kt#L22-L77), [Flutter surface wrapper](https://github.com/Moonfin-Client/Moonfin-Core/blob/294513a2037ee91a9902b38ee4c93179db48c915/packages/moonfin_native_video/lib/src/media3_video_view.dart#L28-L58), [Aether view](https://github.com/Moonfin-Client/Moonfin-Core/blob/294513a2037ee91a9902b38ee4c93179db48c915/lib/ui/widgets/aether_video_view.dart#L5-L64)).
- Centralize TV/gamepad navigation mapping ([gamepad navigation scope](https://github.com/Moonfin-Client/Moonfin-Core/blob/294513a2037ee91a9902b38ee4c93179db48c915/lib/util/focus/gamepad/gamepad_navigation_scope.dart#L15-L47), [mapping](https://github.com/Moonfin-Client/Moonfin-Core/blob/294513a2037ee91a9902b38ee4c93179db48c915/lib/util/focus/gamepad/gamepad_navigation_scope.dart#L161-L251)).
- Budget for platform release work. Moonfin's tvOS flow installs a Flutter fork and its build matrix contains substantial per-platform jobs ([tvOS workflow](https://github.com/Moonfin-Client/Moonfin-Core/blob/294513a2037ee91a9902b38ee4c93179db48c915/.github/workflows/build-tvos.yml#L1-L70), [main build workflow](https://github.com/Moonfin-Client/Moonfin-Core/blob/294513a2037ee91a9902b38ee4c93179db48c915/.github/workflows/build.yml#L1-L63)).

Moonfin declares GPL-2.0-or-later ([license statement](https://github.com/Moonfin-Client/Moonfin-Core/blob/294513a2037ee91a9902b38ee4c93179db48c915/README.md#L165-L170)). Under the current MIT Photon posture, use its code only as conceptual/reference material. Copying or linking needs an explicit product-license decision and legal review.

### Moonlight

Moonlight proves the value of a small cross-platform streaming core with decoder/audio callbacks and platform renderers. `moonlight-common-c` is shared by PC, Android, iOS, and Chrome clients and exposes decoder/audio lifecycle callbacks ([project README](https://github.com/moonlight-stream/moonlight-common-c), [public API](https://github.com/moonlight-stream/moonlight-common-c/blob/master/src/Limelight.h)). Moonlight Qt demonstrates H.264/HEVC/AV1 hardware decode, HDR, high-rate input, and multiple Linux decode paths in a production game client ([Moonlight Qt features](https://github.com/moonlight-stream/moonlight-qt/blob/master/README.md)).

It is not directly reusable for the transport: it implements NVIDIA GameStream/Sunshine rather than Quasar WebRTC. Both `moonlight-common-c` and Moonlight Qt are GPL-3.0, so direct reuse would also change Photon’s licensing obligations. Use the callback boundaries, input/pacing tests, device matrix, and packaging lessons as prior art.

### SDL3

SDL3 is especially relevant as an optional input/window/audio substrate, not as the WebRTC engine. It provides low-level audio, keyboard, mouse, joystick, and graphics access and is documented on all named platforms including tvOS, though the maintainers caution that less-common platforms are not all continuously tested ([SDL3 overview](https://wiki.libsdl.org/SDL3/FrontPage), [platform list](https://wiki.libsdl.org/SDL3/README-platforms)).

Spike it for desktop raw input and controller normalization. Do not let SDL ownership of a window block embedding the native Apple/Android presentation surface or platform-native accessibility/focus.

## Audio and input principles

### Audio

- Keep video and audio as separate peer connections exactly as offered; do not reunify them in a client-level A/V synchronizer that restores the latency Quasar removed server-side.
- Make video freshness the primary clock for game streaming. Bound audio buffering independently and expose underruns, queue depth, and drift.
- Decode Opus once. Avoid passing PCM across Swift/Kotlin/Dart/JS bridges. If a platform audio sink fails the latency gate, replace only the sink, not the transport.
- The microphone path is optional and negotiated at launch. Permission denial or mute must not force renegotiation; attach/replace the source on the existing sender when the offer includes it.

### Input

- Capture at the native event source, normalize once, serialize the current Quasar JSON in the shared core, and send immediately on the video peer connection's reliable/ordered channel.
- Use a bounded lock-free or low-contention queue between OS callbacks and the WebRTC thread. Coalesce only where the contract and measurements permit; never block an OS input callback on Rust/Swift/Kotlin UI work.
- Preserve make/break ordering for keys and buttons. On focus loss, disconnect, or takeover, synthesize releases locally and rely on the server's release safeguards.
- Relative pointer, remote/focus navigation, touch overlays, and gamepad state are distinct input modes. Do not force all of them through a single “pointer event” abstraction.
- Timestamp and sequence high-rate relative motion using the contract’s optional fields. Include controller sampling-to-send and input-to-photon metrics in acceptance.

## Testability and release architecture

The shared core should be deterministic without a GPU or network:

- transcript tests for every signaling message, close code, dual-PC interleaving, ICE restart, reattach/takeover, and app-swap-without-renegotiation;
- golden tests for evdev/W3C gamepad mappings and capability reports;
- property/state-machine tests for cancellation and teardown from every session state;
- a fake media engine for UI tests and a fake shell clock/input source for the core;
- captured SDP/RTP fixtures from both Quasar rigs, versioned with the server/protocol SHA that produced them;
- a headless live harness using the same shared core and media engine, not a browser peer.

CI should build the shared core for every target from the start, while hardware tests run on a smaller device lab:

| Lane | Required evidence |
|---|---|
| Every PR | format/lint/unit/state-machine tests; protocol pin; Rust cross-builds; Apple/Android binding generation |
| macOS device | exact Quasar connection, hardware decoder, 30-minute stream, sleep/wake, display change, controller and 1000 Hz mouse |
| Linux GPU matrix | Intel/AMD/NVIDIA, Wayland/X11, packaged/unpackaged, decoder memory caps and CPU-map detection |
| Apple mobile/TV | physical iPhone/iPad/Apple TV, controller/remote, audio interruption, thermal and background lifecycle |
| Android | representative Qualcomm/MediaTek/Google devices and Android TV, surface recreation and thermal tests |
| Windows | Intel/AMD/NVIDIA, D3D11 device loss, Raw Input/GameInput |

Release artifacts must pin Rust, GStreamer/libwebrtc, native SDK, and plugin revisions. Generate an SBOM and codec/plugin license manifest. A “builds on target” check is not a streaming certification.

## Runnable decision spikes

These are decision experiments, not production tickets. Each should produce source, a repeatable command, raw metrics, and a short result note.

### Spike 0 — freeze the observed Quasar wire

Against both AMD and NVIDIA rigs:

1. Launch every currently permitted codec/profile with a no-browser signaling session.
2. Capture both offers, ICE-server coordinates, DataChannel properties, mic/no-mic audio offers, restart-ICE flow, reattach/takeover close codes, and an app swap.
3. Add transcript fixtures and assert exact answerer behavior.
4. Reconcile the H.264-only versus H.264/HEVC/AV1 documentation drift before implementing selection policy.

**Gate:** no media-engine spike proceeds on an assumed SDP shape.

### Spike 1 — macOS GStreamer/libwebrtc transport bake-off

Build two minimal answerers with the same native VideoToolbox/Metal presenter and the same metrics/input harness:

- GStreamer `webrtcbin`, with every latency/jitter/drop policy printed at startup;
- pinned libwebrtc, preferably using the maintained Apple artifact path rather than an ad hoc binding.

Both must implement dual peer connections, trickle ICE, reliable/ordered input, Opus output, optional microphone, ICE restart, reattach, takeover handling, and swap without renegotiation.

**Gate:** no protocol exceptions, no software decode for a certified stream, stable teardown/reconnect over 100 cycles, and comparable raw data under identical network impairment.

### Spike 2 — macOS decode/present and latency proof

Test 1080p120, 1440p120, and 4K60 where the rig/display support them. Record at least:

- glass-to-glass and input-to-photon p50/p95/p99;
- capture/encode, network+jitter, decode, queue-to-present, and total frame age;
- first-frame time, present FPS/interval standard deviation, stale-frame drops, audio queue/underruns;
- CPU/GPU utilization, power/thermal state, allocations, frame maps, and texture uploads.

Compare AVSampleBufferDisplayLayer and CVPixelBuffer-to-Metal presentation if both are viable. Inspect negotiated formats and instrument any CPU map/copy.

**Gate:** select the engine on sustained p95/p99 and recovery quality, not median-only latency. “Zero-copy” passes only when the observed decode-to-present path has no full-frame CPU readback/upload.

### Spike 3 — Linux proof of the winning seam

Run the selected engine on AMD, Intel, and NVIDIA where available, under native Wayland and X11. Exercise 1000 Hz relative mouse, multiple gamepads, audio, window/fullscreen transitions, and a 30-minute impaired-network run.

**Gate:** at least one reproducible hardware path per supported GPU family, explicit failure rather than silent CPU fallback for certified profiles, and no architectural change to the shared session/media boundary.

### Spike 4 — FFI and lifecycle torture test

Connect a Swift shell and a Linux shell to the same Rust state/action API. Repeatedly start, cancel during DNS/API/signaling/ICE/decode, background, destroy/recreate the surface, reconnect, and stop while input is held.

**Gate:** no use-after-free/deadlock, bounded shutdown, no frame/PCM bridge crossing, and deterministic terminal state in 1,000 randomized lifecycle sequences.

### Spike 5 — iOS/iPadOS/tvOS artifact and device proof

Build the winning engine as one reproducible Apple artifact and run it on physical iPhone, iPad, and Apple TV. Validate controller/remote focus ownership, audio session/microphone permission, surface recreation, thermal throttling, and App Store static-link/plugin licensing.

**Gate:** tvOS is a first-class build/test lane with an explicit minimum OS. A simulator-only or fork-only proof does not pass.

### Later spikes — Android, then Windows

On Android, compare the shared engine's MediaCodec surface path with the platform libwebrtc decoder path and verify low-latency codec flags at runtime. On Windows, compare GStreamer D3D11 memory with a native libwebrtc/Media Foundation D3D11 path. The same protocol and latency harness must decide both.

## Decision gates and fallback rules

Adopt **Rust + GStreamer + native shells** for macOS after Spikes 0–2 only if all are true:

- exact current Quasar protocol behavior, including two peer connections and recovery, passes without server changes;
- macOS uses hardware decode and an observed no-full-frame-CPU-copy presentation path;
- its sustained p95/p99 interaction latency and loss recovery are no worse than the libwebrtc comparator within measurement error;
- jitter/queue limits remain stable under the agreed impaired-network suite;
- Apple mobile/tvOS artifacts can be reproduced and licensed for distribution;

Spike 3 then exercises the winning seam on Linux alongside macOS product work. A Linux-specific
failure can require a platform media adapter, but it does not retroactively block the evidence-based
macOS selection or unrelated macOS product work.

If GStreamer fails latency/recovery but libwebrtc passes, adopt the same Rust core and native shells with a C++ libwebrtc media island. If both shared engines fail only on one platform, write one platform media adapter rather than abandoning shared protocol/session state. If both fail the Quasar wire, fix the interoperability bug or amend the protocol explicitly; do not create an undocumented client-only transport.

## Remaining factual gates

1. Which codecs/profiles do the deployed AMD and NVIDIA rigs actually offer today, and which are policy-enabled for native clients?
2. What minimum macOS and tvOS versions do the selected Apple artifacts and physical target devices support?
3. What adaptive jitter ceiling preserves the agreed 80 ms RTT, plus or minus 20 ms jitter, 2 percent random loss, and burst-loss floor without hiding unacceptable latency?
4. Which AMD, Intel, and NVIDIA Linux driver baselines can be certified under x86_64 Wayland?

## Final recommendation

Start Photon as a **native streaming system with shared policy**, not a cross-platform UI application:

- shared Rust protocol/session core;
- replaceable media engine, with tuned GStreamer `webrtcbin` first and libwebrtc as the mandatory measured comparator;
- hardware-native decode and presentation adapters that retain platform GPU buffers;
- small native shells and native input capture;
- macOS vertical slice and media selection, then a Linux proof alongside macOS product work, followed by reuse of the Apple adapter for iOS/iPadOS/tvOS before Android and Windows;
- protocol, latency, copy-path, device, and packaging evidence as release gates.

That course optimizes for Quasar's actual differentiator—low-latency, high-quality interactive streaming—while containing maintenance at the seams where sharing is genuinely safe. It also preserves the option to change media engines without rewriting authentication, session behavior, input contracts, telemetry, or product UI.
