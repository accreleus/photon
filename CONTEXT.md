# Photon

Photon is Quasar's first-party player client. It presents a native player experience while
remaining compatible with a user's self-hosted Quasar instance.

## Language

**Quasar instance**:
A self-hosted Quasar deployment that authenticates players, exposes their library, launches
sessions, and coordinates streaming.
_Avoid_: Backend, cloud, Photon server

**Player**:
A person using Photon to find, launch, and interact with an application streamed by a Quasar
instance.
_Avoid_: Administrator, operator, client

**Reference client**:
The first complete, certified Photon client whose behavior and evidence establish the baseline
for later platforms. The initial reference client is macOS on Apple Silicon.
_Avoid_: Prototype, universal client

**Shared policy**:
The platform-independent Quasar behavior that every Photon client must preserve, including
session state, compatibility, input meaning, capability reporting, and diagnostics.
_Avoid_: Shared media, business logic

**Media engine**:
The replaceable implementation that receives Quasar's real-time media and input channel, manages
transport recovery, and routes encoded media to platform hardware.
_Avoid_: Player backend, renderer, transport

**Delay budget**:
The shared-policy decision of how much delay each stage of the audio path holds (receive jitter,
decoded queue, platform sink) relative to the video playout target, answered as the depths the
media engine programs.
_Avoid_: Audio latency config, sink tuning, buffer settings

**Presentation adapter**:
The platform-specific path that retains decoded frames in native media or GPU memory and presents
them according to the display clock.
_Avoid_: UI renderer, video callback

**Player shell**:
The application experience around the stream: navigation, accessibility, permissions, windows,
focus, credentials, and lifecycle. One Rust application on GPUI (ADR-0004).
_Avoid_: Wrapper, frontend

**Certification**:
Recorded evidence that a platform and hardware path meets Photon’s compatibility, hardware-decode,
presentation, stability, and latency requirements.
_Avoid_: Compiles, supported in theory

**Protocol release**:
A pinned Quasar Protocol revision against which Photon generates control models and proves wire
compatibility.
_Avoid_: Server version, API copy
