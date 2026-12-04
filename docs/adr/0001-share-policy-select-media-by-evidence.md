---
status: accepted
---

# Share policy and select media engines by evidence

Photon will share Quasar policy and deterministic state in a Rust module while native player
shells and presentation adapters retain ownership of OS objects, decoded frames, and audio
buffers. The media engine remains replaceable and will be selected by an exact-protocol,
same-hardware GStreamer-versus-libwebrtc bake-off; a single engine is preferred for maintenance,
but platform certification may select a different adapter when quality evidence requires it. This
shape preserves cross-platform behavior without forcing latency-critical media through a UI FFI or
assuming that one multimedia stack is optimal everywhere.

## Considered options

- A shared Flutter application was rejected as the architectural center because Photon’s hard
  problem is the native real-time path, and broad Flutter coverage still requires platform media
  implementations and a forked tvOS toolchain.
- Independent native clients were rejected because they would duplicate Quasar signaling,
  recovery, input, compatibility, and telemetry behavior.
- A mandatory homogeneous media engine was rejected because lowest latency and presentation
  quality outrank implementation uniformity.

## Consequences

- UniFFI carries low-rate typed state and actions; a small C interface may attach native surfaces.
- Decoded pixels, PCM, raw pointer samples, and controller polling remain on the platform/media
  side of the seam.
- GStreamer is the leading hypothesis and libwebrtc the mandatory comparator; selection follows
  the recorded macOS gates. The winning seam is then exercised on Linux alongside macOS product
  work rather than acting as a selection prerequisite.
