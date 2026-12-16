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

**Session presentation model**:
Core's account of what a session looks like from Play to its end (`core::session_view`, ADR-0006):
the launch loader, the held card or toast, Continue playing, rejoining and the end summary. Every
shell draws it and none decides it.
_Avoid_: Session UI state, loading screen logic

**Press**:
A Play the player made that core has not yet answered. It carries what was asked (app, launch
choice, resume) and what was already true when it was pressed, so an old problem or session is not
taken for the answer.
_Avoid_: Pending launch, request

**Queued Play**:
A Play pressed while a cancelled launch is still winding down. It is held, and sent once the
cancelled session has ended.
_Avoid_: Deferred launch, retry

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
