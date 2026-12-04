# Photon native-client architecture reset

> **Superseded for planning, 2026-11-14.** The current plan is
> [photon-0.6-client-spec.md](photon-0.6-client-spec.md) (Quasar 0.6, native UI per platform,
> Android deferred). Where the two disagree, the 0.6 spec wins. This document is kept as the
> record of the reset's reasoning.

## Problem Statement

Photon's existing implementation and Phase 9 direction were an initial experiment. They assume a
specific Rust/UniFFI/libwebrtc architecture, describe macOS as substantially complete, and contain
protocol pins and generated models that no longer agree with the current Quasar Protocol revision.
They cannot be treated as the plan for a production client.

Quasar needs a first-party, player-only client that starts with macOS on Apple Silicon and can
expand to Linux, iOS/iPadOS, tvOS, Android, and finally Windows. Streaming latency and presentation
quality dominate the design. The client must interoperate with the current self-hosted Quasar
server, retain native hardware decode and presentation on every platform, and avoid duplicating
Quasar session behavior across unrelated clients.

## Solution

Build Photon as a native streaming system with shared policy. A deep Rust module owns deterministic
Quasar behavior behind one state/action interface. Native player shells own product experience and
OS lifecycle. A replaceable media-engine interface owns Quasar's dual-WebRTC receive path and
DataChannel, while presentation adapters retain decoded media in platform-native memory.

Before selecting the media implementation, derive a replayable wire baseline from the pinned
Quasar Protocol revision plus the matching Quasar implementation and deterministic tests. Then run
a same-hardware bake-off between tuned GStreamer `webrtcbin` and pinned libwebrtc on macOS. The
reusable candidate harness validates normalized runtime SDP/ICE and deployed encoder behavior on
both Quasar test rigs. Select the engine using p95/p99 interaction latency, frame pacing, loss
recovery, copy-path, and lifecycle evidence. After selection, exercise the winning seam on Linux
alongside construction of the complete macOS reference client; the checkpoint informs portability
without blocking macOS product work.

The finished macOS reference client provides the complete player experience: secure multi-server
authentication, polished native library and launch flows, video and audio, microphone, keyboard,
relative mouse, multiple gamepads, fullscreen, reconnection and takeover, diagnostics,
accessibility, signed packaging, and safe updates. It must at least match the Quasar web client on
identical hardware and stream settings, with improvement as the target.

## User Stories

1. As a Quasar player, I want to install Photon on Apple Silicon, so that I can use Quasar without a browser.
2. As a Quasar player, I want to save multiple Quasar instances, so that I can use more than one self-hosted deployment.
3. As a Quasar player, I want Photon to prefer encrypted connections, so that my credentials and sessions are protected.
4. As a LAN player, I want to explicitly approve an HTTP-only instance after a clear warning, so that a local deployment remains usable without weakening every connection.
5. As a player using a private certificate authority, I want Photon to trust that authority or a pinned certificate, so that self-hosting does not require disabling certificate verification.
6. As a player, I want my tokens stored in the system credential vault, so that application files do not expose them.
7. As a player, I want to sign in and sign out of each saved instance, so that account state is predictable.
8. As a player, I want incompatible client and server versions explained before launch, so that version skew does not become a mysterious streaming failure.
9. As a player, I want optional features to degrade additively across versions, so that ordinary server and client upgrades do not force lockstep deployment.
10. As a player, I want to browse my Quasar library in a polished native interface, so that finding an application feels at home on my device.
11. As a player, I want to search and filter my library, so that large collections remain navigable.
12. As a player, I want application details and available launch profiles, so that I understand what I am starting.
13. As a player, I want the client to report measured decoder and display capabilities, so that Quasar chooses a stream my device can sustain.
14. As a player, I want to launch without selecting a contradictory client-side codec, so that Quasar's profile resolution remains authoritative.
15. As a player, I want clear queued, starting, connecting, running, reconnecting, and terminal states, so that I know what Photon is doing.
16. As a player, I want to cancel a launch from every non-terminal state, so that a stalled attempt does not consume a server slot.
17. As a player, I want Photon to discover an existing active session, so that restarting the app does not create a duplicate session.
18. As a player, I want Photon to reattach after an app restart, so that a recoverable client failure does not end my game.
19. As a player, I want automatic reconnection after a transient media interruption, so that short network problems do not end the session.
20. As a player, I want an explicit takeover flow where Quasar permits it, so that I control which client owns my active stream.
21. As a player, I want application swap to preserve the current media session, so that switching applications does not introduce an unnecessary renegotiation.
22. As a player, I want hardware-decoded H.264 and HEVC, so that common Quasar streams remain efficient and responsive.
23. As a player with supported hardware, I want hardware-decoded AV1, so that Photon can use Quasar's highest-efficiency compatible rung.
24. As a player, I want decoded frames to remain in native media or GPU memory, so that avoidable copies do not add latency or power consumption.
25. As a player, I want Metal-backed presentation synchronized to the display, so that macOS playback is smooth and current.
26. As a player, I want Photon to drop stale frames rather than present them late, so that visual freshness wins over video completeness.
27. As a player, I want certified 1080p120, 1440p120, and 4K60 modes where my hardware supports them, so that high-refresh and high-resolution displays are useful.
28. As a player, I want accurate color and 10-bit-ready media handling, so that future HDR support does not require replacing the media seam.
29. As a player, I want low-latency stereo Opus output, so that audio remains responsive without pulling video into a large synchronization buffer.
30. As a player, I want to choose my audio output device, so that Photon follows my setup.
31. As a player, I want to select, mute, and replace my microphone without renegotiating, so that voice input remains controllable during a session.
32. As a player, I want optional platform voice processing, so that I can choose between cleanup and the shortest microphone path.
33. As a keyboard player, I want complete make/break input mapping, so that games do not receive missing or stuck keys.
34. As a mouse player, I want native relative motion without operating-system acceleration, so that aiming is precise.
35. As a high-polling-rate mouse player, I want input callbacks to avoid UI and FFI stalls, so that sampling cadence reaches Quasar promptly.
36. As a gamepad player, I want W3C-standard buttons and axes, so that common controllers behave consistently with Quasar's input contract.
37. As a local multiplayer player, I want multiple controllers assigned predictably, so that each controller retains its player identity.
38. As a player, I want held inputs released on focus loss, disconnect, or takeover, so that a disrupted session does not leave controls stuck.
39. As a player, I want fullscreen transitions that preserve the stream and input capture, so that changing presentation mode is not disruptive.
40. As a player, I want a latency and frame-pacing HUD, so that I can distinguish server, network, decode, and presentation problems.
41. As a player, I want Photon to report stream health to my own Quasar instance, so that the self-hosted system can diagnose native sessions.
42. As a privacy-conscious player, I want no vendor telemetry by default, so that usage data stays with my configured instance.
43. As a player seeking support, I want to inspect a diagnostic bundle before exporting it, so that I control what leaves my device.
44. As a player on an imperfect LAN or VPN, I want the session to survive bounded jitter and packet loss, so that ordinary Wi-Fi does not cause disconnects.
45. As a player, I want degraded-network latency reported honestly, so that adaptation does not hide a growing buffer.
46. As a keyboard-only player, I want the entire product flow operable without a pointer, so that Photon is accessible.
47. As a screen-reader user, I want native labels and state announcements, so that library, launch, and session flows are understandable.
48. As a low-vision player, I want scalable text and visible focus, so that the interface remains readable.
49. As a motion-sensitive player, I want reduced-motion behavior, so that decorative transitions respect my system preference.
50. As a controller user, I want to navigate the complete player shell without a mouse, so that the interaction model can extend to tvOS.
51. As a player, I want signed updates downloaded in the background and installed only after confirmation, so that Photon stays current without interrupting a session.
52. As a cautious player, I want a stable update channel, so that I receive well-tested releases.
53. As a tester, I want an opt-in beta channel, so that I can validate upcoming changes without moving every player to prerelease builds.
54. As a Linux player, I want an AppImage release, so that Photon can be installed without depending on Flathub acceptance.
55. As a Linux player, I want certified x86_64 Wayland paths on AMD, Intel, and NVIDIA, so that hardware acceleration is an evidenced product claim.
56. As an iPhone or iPad player, I want the Apple player behavior reused with device-native lifecycle and controls, so that later mobile clients are consistent without pretending to be macOS.
57. As an Apple TV player, I want a focus-, remote-, and controller-native shell, so that the living-room client does not inherit pointer assumptions.
58. As an Android player, I want a native Compose/View shell around a hardware surface, so that later Android support does not move frames through UI memory.
59. As a future Windows player, I want the shared policy to remain buildable before the Windows shell is scheduled, so that Windows-last does not become a rewrite.
60. As a Photon maintainer, I want one deterministic shared policy implementation, so that compatibility and lifecycle fixes apply to every platform.
61. As a Photon maintainer, I want media engines to satisfy one narrow interface, so that quality evidence can replace an engine without rewriting product behavior.
62. As a Photon maintainer, I want current and previous protocol transcript fixtures, so that compatibility regressions are detected before device testing.
63. As a Photon maintainer, I want reproducible pinned media artifacts and an SBOM, so that releases can be rebuilt and audited.
64. As a Photon maintainer, I want the old experiment replaced incrementally in the same repository, so that history remains available without maintaining two clients.

## Implementation Decisions

- Photon is strictly a player product. Quasar administration remains in the web application.
- The first client must interoperate with the current Quasar server and protocol. Additive contract
  changes are permitted when explicitly approved; a custom transport or undocumented client-only
  behavior is not.
- Platform order is macOS on Apple Silicon, Linux x86_64 Wayland, iOS/iPadOS, tvOS, Android, then
  Windows. Steam Deck, Linux ARM64, and X11 are later certification targets; Intel macOS is not a
  Photon target.
- A deep shared-policy module owns authentication, generated control models, launch behavior,
  signaling state, session lifecycle, retry and cancellation, input serialization, capability
  reporting, compatibility, telemetry aggregation, and immutable client state.
- The shared-policy module exposes one typed state/action interface to player shells. Its interface
  includes invariants, terminal behavior, cancellation, and event ordering; callers do not
  orchestrate protocol steps themselves.
- The media-engine seam is real because a fake, GStreamer, libwebrtc, and possible platform adapter
  must satisfy it. It owns the two Quasar peer connections, SDP/ICE application, track routing,
  DataChannel delivery, jitter policy, recovery operations, stats, and shutdown.
- The media-engine interface carries lifecycle commands, offers/candidates, native surface handles,
  input bytes, microphone source replacement, and timestamped observations. It never exposes RGBA
  frames or per-frame PCM.
- GStreamer `webrtcbin` is the leading media hypothesis because it matches Quasar's GStreamer
  sender, integrates with Rust, supports Linux well, and publishes current Apple mobile/tvOS
  artifacts. Its 200 ms default jitter latency, packaging, plugin licensing, and actual copy path
  are rejection risks rather than acceptable defaults.
- Pinned libwebrtc is the mandatory comparator. If it materially wins p95/p99 latency, recovery,
  pacing, or Apple viability, it becomes a small C++ media implementation without moving Quasar
  policy out of Rust.
- If both candidates meet the gates within measurement error, choose GStreamer. Prefer a common
  engine, but permit a platform-selected adapter when certification shows a material quality gain.
- Use audited official or maintained binary media artifacts for ordinary builds. A separate,
  reproducible dependency pipeline may produce patched artifacts later. Avoid broad bindings to
  unstable libwebrtc internals.
- Presentation adapters own hardware frames, color metadata, display pacing, fullscreen, and
  native GPU surfaces. Apple uses VideoToolbox-capable decode and Metal presentation; Linux proves
  hardware paths on AMD, Intel, and NVIDIA under Wayland.
- The macOS certification envelope is SDR 1080p120, 1440p120, and 4K60 where the rig, GPU, and
  display support them. The pipeline remains 10-bit/HDR- and 4K120-ready, but those are not initial
  release blockers.
- Audio and video remain on separate Quasar peer connections. Stereo Opus and microphone are first
  release requirements. Microphone mute and source changes do not renegotiate; voice processing is
  optional. Surround audio is a later addition.
- Native adapters capture keyboard, raw relative mouse, controllers, microphone, focus, and
  permissions. They normalize once and hand shared policy the semantic input; UI work never blocks
  an OS input callback.
- The first release supports W3C-standard buttons/axes and multiple-controller assignment. Rumble,
  gyro, adaptive triggers, and advanced DualSense features require later protocol amendments.
- Touch input is deferred, but shared policy preserves a distinct absolute-input mode so iOS can add
  it without redefining pointer or gamepad semantics.
- SwiftUI owns Apple navigation, library, settings, accessibility, and session overlays. AppKit
  owns macOS window/fullscreen and raw input. Common Apple product behavior lives in shared Swift
  packages while lifecycle and input remain platform-specific.
- GTK4 owns the accessible Linux player shell. SDL3 may normalize controllers and input where it
  earns that role; it does not own a custom-rendered product UI. The selected presentation adapter
  owns the video surface.
- Compose/View surrounds a native Android surface. Windows later uses WinUI or an evidenced SDL3
  shell without changing shared policy.
- UniFFI carries low-rate typed state, actions, configuration, and events to Swift and Kotlin. A
  small stable C interface may attach native surfaces or desktop media handles. Frames, PCM, raw
  pointer samples, and controller polling never cross UniFFI.
- `quasar-protocol` is the single contract source. Generate control request/response models from
  the exact `protocol/openapi.yaml` Git blob pinned by Photon, and wrap them behind the shared
  policy interface. Hand-model signaling, input, lifecycle, and media behavior.
- Quasar consumes that same OpenAPI document through its protocol submodule. Photon must remove or
  repair its stale `p9-02` snapshot workflow before new generation: the current submodule is 118
  commits newer than the snapshot, pins, and generated Rust models.
- Support the current and previous compatible protocol releases through explicit negotiation,
  additive decoding, and versioned transcript fixtures. Warn for unavailable optional behavior and
  hard-gate only genuine incompatibility.
- Player shells preserve player-facing behavioral parity with the web client while using native
  layouts and interaction. They include authentication, multiple servers, library, search, details,
  profiles, launch, session states, settings, and diagnostics.
- Secure connection policy prefers HTTPS, permits HTTP only after a persistent LAN warning,
  supports custom authorities or explicit pins, and has no global certificate-bypass mode. Tokens
  reside in the platform credential vault.
- Session policy supports automatic reconnect, process-restart reattach, active-session discovery,
  explicit takeover, and app swap without renegotiation. One Photon process presents one active
  stream and avoids duplicate launches.
- Accessibility is a macOS release requirement: keyboard operation, screen-reader semantics,
  scalable text, reduced motion, visible focus, and controller navigation cover the whole player
  flow.
- Metrics flow only to the configured Quasar instance. External crash reports and diagnostic
  exports are opt-in and inspectable. There is no vendor telemetry by default.
- macOS ships signed and notarized through direct distribution. Signed update metadata supports
  stable and opt-in beta channels, background download, confirmation before installation, and no
  session interruption. iOS/iPadOS/tvOS later use TestFlight/App Store.
- Linux ships AppImage first. Current Flathub policy excludes AI-assisted Photon through the
  ordinary submission path; Flatpak technology remains available through a self-hosted repository
  or bundle.
- Photon remains MIT. Audited LGPL dependencies are acceptable when redistribution and relinking
  obligations are satisfied. GStreamer Apple static packaging and the selected plugin manifest are
  explicit compliance gates. Moonfin and Moonlight are reference material only.
- The current repository and Git history remain. Stale code is replaced incrementally after this
  spec is approved; no parallel legacy/v2 implementation trees are maintained.

## Testing Decisions

- Tests observe behavior through the shared Photon state/action interface wherever possible. This
  is the primary test seam and the same interface used by player shells.
- The media-engine interface is the justified second test seam: a deterministic fake drives shared
  policy tests, while GStreamer and libwebrtc run the same conformance and measurement suite.
- Shared-policy tests cover authentication outcomes, every session-state transition, cancellation
  from every non-terminal state, retry/backoff, duplicate-launch prevention, reattach, takeover,
  version negotiation, and deterministic teardown.
- Transcript fixtures cover every signaling message, dual-peer-connection interleaving, trickle
  ICE, ICE restart, close codes, microphone/no-microphone offers, reattach, takeover, and app swap
  without renegotiation for the current and previous compatible protocol releases.
- Generated control models are verified against the exact pinned canonical OpenAPI blob. CI fails
  when the protocol gitlink, recorded pin, generated output, or retained snapshot disagree.
- Golden tests cover evdev keyboard mapping, W3C controller mapping, multiple-controller identity,
  capability reports, metrics bodies, and held-input release behavior.
- State-machine and lifecycle property tests randomize cancellation, surface destruction,
  backgrounding, reconnect, and stop. The FFI/lifecycle torture gate requires 1,000 sequences with
  bounded shutdown and no deadlock or stale terminal state.
- Source-derived wire tests compare structured JSON and normalized semantic SDP expectations from
  the pinned Quasar Protocol and Quasar source. They cover each distinct codec/profile/level and
  audio/microphone/extension signature without treating volatile credentials, fingerprints,
  addresses, candidate order, or product-profile aliases as golden contract data.
- The reusable media-candidate harness validates deployed SDP/ICE, effective encoder/plugin
  identity, native-engine interoperability, and swap continuity on the AMD and NVIDIA rigs. It
  tests distinct wire signatures per materially different encoder family instead of every
  profile-by-rig permutation.
- The macOS bake-off uses identical Quasar sessions, stream modes, native VideoToolbox/Metal
  constraints, input, audio, network profiles, and instrumentation for GStreamer and libwebrtc.
- Media selection uses glass-to-glass and input-to-photon p50/p95/p99, decode time, queue-to-present
  age, first-frame time, present interval variance, stale-frame drops, audio queue/underruns,
  recovery time, CPU/GPU use, power/thermal state, and allocations.
- Browser parity on the same hardware and stream profile is the release floor. Improvement is the
  target. Median-only wins do not decide the engine.
- A zero-copy claim passes only when instrumentation shows no full-frame CPU map/readback/upload
  from hardware decode to presentation. Caps or decoder names alone are insufficient.
- Both engines must complete protocol behavior without exceptions, avoid software decode for a
  certified stream, and survive 100 connect/reconnect/teardown cycles.
- Network tests cover clean wired LAN, ordinary Wi-Fi, impaired Wi-Fi, and VPN. The provisional
  floor sustains a session at 80 ms RTT, plus or minus 20 ms jitter, 2 percent random loss, and
  short burst loss while reporting the resulting latency honestly.
- macOS device certification uses physical Apple Silicon hardware and covers 30-minute streams,
  sleep/wake, display changes, fullscreen, audio-device changes, microphone permission, controller
  changes, accessibility, and a 1000 Hz mouse.
- The non-blocking Linux checkpoint runs beside macOS work. It proves the same seam under x86_64
  Wayland on at least one hardware path without redesign; full Linux certification later covers AMD,
  Intel, and NVIDIA and explicitly rejects silent software fallback.
- A feature is certified only with physical hardware, a hardware decoder, observed presentation,
  sustained streaming, and stored evidence. Builds, simulators, and software decode are CI signals,
  not certification.
- Player-shell tests use a fake media engine through the real shared state/action interface and
  exercise native accessibility, navigation, error, and update behavior without a live stream.
- Release verification pins Rust, the selected media artifact, native SDKs, generator versions, and
  plugin revisions; emits an SBOM and license manifest; and verifies signatures and update metadata.

## Out of Scope

- Quasar administration, host management, application installation, and profile editing.
- Replacing Quasar's WebRTC contract, building a custom RTP/QUIC/WebTransport transport, or changing
  the server media path without separate measured evidence and approval.
- Shipping STUN/TURN as part of this work. Photon remains LAN/VPN-promoted, while its peer connection
  construction consumes ICE-server coordinates so later WAN support is additive.
- Intel macOS support or certification.
- Production Linux certification during the macOS media bake-off; Linux runs a non-blocking seam
  checkpoint first. X11, ARM64 Linux, Steam Deck specialization, and Flathub publication are later.
- A finished iOS/iPadOS, tvOS, Android, or Windows shell in the first macOS reference-client release.
- Touch UI in the first release. The input model remains ready for a later absolute-touch adapter.
- HDR and 4K120 as initial release gates, while preserving 10-bit surfaces and color metadata.
- Surround audio, rumble, gyro, adaptive triggers, and advanced DualSense behavior.
- Silent updates, forced session interruption for updates, vendor telemetry, or a global TLS bypass.
- Direct code reuse from GPL Moonfin or Moonlight projects.

## Further Notes

- The supporting primary-source analysis is in `docs/research/native-client-architecture-options.md`.
- Moonfin is architectural reference material for broad native-surface delivery and platform release
  cost. It is a VOD-oriented Flutter application, not a Quasar WebRTC or input implementation.
- The first execution sequence is: derive deterministic fixtures from the pinned protocol and
  matching Quasar source; prove the shared-policy interface against those fixtures; build the
  reusable candidate harness; validate normalized runtime behavior on both rigs while running the
  macOS GStreamer/libwebrtc bake-off; prove VideoToolbox-to-Metal presentation; record the media
  decision; then exercise the winning seam on Linux alongside construction of the finished macOS
  product.
- GStreamer is selected only if exact Quasar behavior passes, macOS demonstrates hardware decode
  without full-frame CPU copies, sustained p95/p99 and recovery are no worse than libwebrtc within
  measurement error, impaired-network queues remain bounded, and Apple artifacts can be reproduced
  and distributed compliantly. The subsequent Linux checkpoint validates the chosen seam without
  blocking macOS product work.
- If GStreamer fails and libwebrtc passes, the shared policy and player-shell design remain intact.
  If both fail on one platform, add a platform media adapter. If both fail the Quasar wire, fix the
  interoperability defect or approve a contract amendment rather than inventing undocumented wire
  behavior.
- The spec's first implementation prerequisite is canonical contract hygiene: align the Photon
  submodule gitlink, honest protocol release label, generated models, and any retained snapshot.
  The canonical OpenAPI document is hand-authored in `quasar-protocol`; Quasar and Photon consume
  that single Git blob through submodules.
