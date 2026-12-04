# Photon inventory (main @ 5413652, last commit 2026-09-30, 647 commits)

## 1 Layout / LOC (rs/swift/py/sh, excl target/.build)
- core/src 85.8k (44.5k is api/generated.rs, OpenAPI codegen) => ~41k handwritten; core/tests 9.4k
- harness 10.7k; shells/macos 17.1k Swift; shells/apple-shared 12.7k (incl generated UniFFI quasar_client_core.swift); shells/ios 3.9k; shells/tvos 2.1k; shells/linux 7.0k Rust (own workspace); spike 4.2k (retired libwebrtc comparator + native-client); scripts 5.7k; third_party: 4 vtdec patches vs gst-plugins-bad 1.28.6/.7 + prebuilt libgstapplemedia.dylib; protocol/ = submodule quasar-protocol (protocol.pin; stale vs #279).
- Workspace members: core, harness. Languages: Rust, Swift, python/bash scripts.

## 2 Core architecture (core/src)
player.rs (5.5k, THE policy/state machine: auth, library, admission, launch ladder, reattach, teardown, held-input release; holds no threads, clock-driven), control/ (REST client + error model), signaling.rs (+media_gstreamer/signaling*.rs), tls_pin.rs, capability.rs, delay_budget.rs, playout.rs, stream_health.rs, diagnostics.rs, input.rs/keymap.rs, launch_options.rs, media_candidate.rs (MediaCandidate trait = engine seam), media_shared/ (latency, present, metal_render), media_gstreamer/ (engine; apple.rs, linux.rs, pipeline, audio, microphone, video, telemetry), wire.rs, api/generated.rs.
FFI: UniFFI proc-macro mode (core/src/ffi.rs, ffi_player.rs [FfiPlayer], ffi_media.rs; bin/uniffi_bindgen.rs); crate-type lib+staticlib+cdylib; Swift bindings generated to shells/apple-shared/Sources/QuasarCore/quasar_client_core.swift + QuasarCoreFFI.xcframework (build product). Cargo header says "SwiftUI / Compose / egui" shells planned. Linux shell uses core as plain Rust lib.
Async: tokio + tokio-tungstenite only inside gstreamer-* feature flags (signaling); Player itself sync/lock-based (Mutex), shell supplies HttpTransport (Swift URLSession; Linux reqwest).
Features: gstreamer-macos (objc2, metal, core-video), tvos-patched-applemedia, gstreamer-linux. libwebrtc comparator retired (#219).

## 3 Media per platform
- Single engine: GStreamer webrtcbin (ADR-0002, provisional), jitter latency tuned (video 100ms, audio 80ms), NACK/RTX/ULPFEC, adaptive playout, mic send.
- macOS: vtdec_hw VideoToolbox, zero-copy CVPixelBuffer/IOSurface -> CVMetalTextureCache -> CAMetalLayer (metal_render.rs 2k lines, objc2). FullFrameCpuCopies=0 on live rigs; first frame 68-84ms; decode p50 ~1.4ms. Patched vtdec (HEVC SPS DPB 269->1.3ms, AV1 av1C synth, reorder depth) built via build-gstreamer-patched-macos.sh. Bundling: stage-gstreamer-macos.sh recursively copies non-system dylibs into Contents/Frameworks, rpath script, SBOM/compliance scripts, package-macos.sh, SIGNING.md.
- iOS: shell scaffold, engine NOT built ("NoMediaEngine"; STATUS 09-03). Feasibility doc recommends GStreamer iOS xcframework, static plugin registration; blocker = LGPL static-link/App Store licensing question. Later tvOS work (#265-269) built patched applemedia for tvOS => tvOS engine seems to exist now (fetch-tvos-gstreamer.sh, tvos_probe.rs); iOS status needs re-check (STATUS.md stale, dated 09-03).
- Linux: GTK4/libadwaita shell, nvh264dec/VA + gtk4paintablesink, PipeWire/Pulse; smoke test on gpu-test headless weston OK; Wayland GL zero-copy unmeasured. Own workspace, own Cargo.lock; README 31k.
- Audio: audio.rs 1.9k, ring/queue; open issues #225/#209 (~220ms audio lead).

## 4 Reusable vs Apple-specific
Platform-agnostic: player.rs policy, control/, signaling, tls_pin, delay_budget, playout, stream_health, diagnostics, input/keymap, capability, launch_options, media_candidate trait, wire, harness, protocol codegen, GStreamer pipeline/audio/signaling/telemetry (shared by gstreamer-macos & -linux features; shared engine, platform adapter = apple.rs/linux.rs).
Apple-specific: media_shared/metal_render.rs, present.rs(?), apple.rs, objc2 deps, all Swift shells (macos 17k, ios, tvos), apple-shared, patched applemedia, bundling/signing scripts.
Android: NONE. No .kt/gradle/AndroidManifest/JNI. Only mentions: UniFFI comments ("Compose"), spec story 58 "native Compose/View shell around hardware surface", platform order macOS, Linux, iOS, tvOS, Android, Windows. UniFFI does support Kotlin so FfiPlayer is nominally reusable; GStreamer Android engine (MediaCodec/AMC + surface) unwritten.

## 5 Docs
- docs/STATUS.md (2026-09-03, stale): macOS headless-proven only; nothing verified on-screen; iOS no engine; Linux PR #137 then.
- spec/native-client-architecture-reset.md: macOS reference client first; platform order macOS, Linux, iOS/iPadOS, tvOS, Android, Windows; Android = Compose/View around native surface.
- research/native-client-architecture-options.md (44k): "Do not select Flutter, React Native, KMP, SwiftUI as the architecture" - receive path (WebRTC->HW decode->GPU surface) is the architecture; shared Rust core + thin native shells; GStreamer first, libwebrtc comparator. NO dedicated React Native UI research doc found in repo (grep of docs finds RN only in this doc, ADR-0001, spec) - the ~2026-10 RN research is not in main; look elsewhere.
- adr/0001 share policy, select media by evidence; adr/0002 GStreamer provisional (gates met: 0 copies, 68-84ms first frame; libwebrtc fails zero-copy gate).
- research/ios-media-engine-feasibility, linux-client-host-discovery, ncr-02-quasar-source-audit; docs/spec/native-client-spec, phase10 IA/wireframes, product-ux-specification, update-channels, plan-2026-07-14/15; design/hud-v3-reference.html (v3 UI source); docs/evidence (27), reviews, security.

## 6 Open issues (accreleus/photon, 38)
Epic NCR-08..18 (#59-#70, #52) all "ready-for-agent" still open (Linux proof, sign-in, library, launch, session preservation, audio, a11y cert, streaming cert, signed dist). Bugs/debt: #277 generated types deny unknown fields; #275 signaling re-attach/restart_ice; #274 sha-256 fingerprint assert; #272 stop_reason; #271 503 host_not_ready; #273 signaling doc amendment 27; #276 device key at login; #278/#279 protocol pin bump b58d71e (amend 50-52, mouse scaling); media: #225/#209 audio ~220ms lead, #224 first-launch flicker 41 rebinds, #226 video observability, #222 Linux audio ring pipewiresink, #116 HEVC vtdec 16-frame DPB (+267ms), #214 re-capture input, #175 library tile blocked by sibling, #185 rig-dev-login pin bug.

## 7 Tooling
- harness (quasar-harness): trace/supervisor/worker two-process crash-safe live runs, fake-gstreamer adapter, impaired network profiles (netem scripts/dev/rig-netem.sh), runtime evidence w/ redaction, tests: trace_transitions, crash_recovery, fake_shell_flow.
- scripts/dev/hud-preview.sh: HudPreview SwiftPM target renders real SessionShelf/LibraryView with mock data, --snapshot PNG in-process (no screen needed).
- scripts/check/check-apple-shells.sh (all Apple shell typecheck/tests), swift-tests.sh, check-accessibility-labels.py, check-protocol-contracts.sh, check-wire-fixtures.sh + derive-wire-fixtures.py, macOS keychain/transport security tests; fixtures/{quasar-wire,quasar-thresholds}; core/tests/player_policy.rs (big policy suite, ~155 helper fan-in).
- scripts/codegen gen-api.sh: OpenAPI -> core/src/api/generated.rs.
- Repo rules: Actions disabled, local builds only; never touch rig infra.
