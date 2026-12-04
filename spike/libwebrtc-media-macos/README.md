# libwebrtc media-macos comparator (spike, not built)

This is a plain snapshot of the P9-05 libwebrtc + VideoToolbox + Metal media path as it stood
immediately before issue #219 retired it from the buildable tree. It is **not** a Cargo package,
carries **no feature flag**, and is not referenced by any workspace member — nothing here compiles
as part of `cargo build`/`cargo check`/`cargo test`.

## Why it's kept

[ADR-0002](../../docs/adr/0002-media-engine-provisional-selection.md) provisionally selected
GStreamer `webrtcbin` over this libwebrtc comparator because the pinned `libwebrtc` 0.3.37 binding
hands the application already-downconverted CPU planes rather than a `VideoBufferType::Native`
`CVPixelBuffer`, so it structurally fails the zero-copy gate regardless of any latency number it
might otherwise post (see `media_macos/present.rs:84-87` in this snapshot;
`media_macos/mod.rs:796` logs `zero_copy_cvpixelbuffer_available=false`). The ADR's rejection
conditions include: "A libwebrtc binding ... gains native `CVPixelBuffer`/IOSurface output, making
a real zero-copy bake-off possible." If that ever happens, this snapshot is the starting point for
reviving the comparator rather than reconstructing it from git history.

## What's here

- `media.rs` — the `Transport` / `DecoderFactory` / `Decoder` / `Present` trait seams this
  comparator implemented, as they stood before issue #219 deleted them from `core/src/media.rs`
  (they had at most one implementation each, all in this comparator).
- `media_macos/mod.rs` — the libwebrtc `PeerConnection` transport, actor wiring, and SDP/profile
  glue (`LibWebRtcTransport`, the engine actor, `p9-05-playback` session driver).
- `media_macos/audio.rs` — the Core Audio (`AudioUnit`) playback sink for decoded Opus PCM.
- `media_macos/sdp.rs` — H.264 profile reconciliation for the libwebrtc SDP munging path.
- `media_macos/present.rs` — the libwebrtc-only frame unpacking (`unpack_frame`,
  `i420_to_packed`) and the `MetalPresent` adapter that fed decoded frames into the shared
  `MetalSink`. The parts of this file the shipping GStreamer path actually depends on
  (`FramePixels`, `FrameSurface`, `MetalSink`, `NullMetalSink`, colorimetry types) moved to
  `core/src/media_shared/present.rs` instead and are not duplicated here.
- `bin/p9-05-playback.rs` — the headless login → launch → libwebrtc answerer → VideoToolbox
  decode → latency JSON → DELETE session acceptance binary, gated on the (now removed)
  `media-macos` feature.

## What moved instead of being deleted

`core/src/media_macos/latency.rs` and `core/src/media_macos/metal_render.rs` had no
libwebrtc-only code (no `#[cfg(feature = "media-macos")]` blocks) — they were already the
candidate-neutral present/observation adapters the GStreamer path depends on, just mounted into
the wrong module via `#[path]`. Issue #219 moved them, unedited, to `core/src/media_shared/` as
real files. They are not part of this snapshot; see git history on their new path (`git log
--follow`) for their full history including their time under `media_macos/`.
