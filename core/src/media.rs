//! The media error type shared by the platform-neutral GStreamer engine and its per-platform
//! adapters.
//!
//! The media path is the one part of the core that is *not* platform-independent: it needs a
//! WebRTC engine, a hardware H.264 decoder, and a GPU surface, all of which differ per platform.
//! [`media_gstreamer`](crate::media_gstreamer) owns the transport/decode/present wiring directly
//! per platform; this module contributes only the error type that wiring reports through.
//!
//! P9-04 originally declared `Transport` / `DecoderFactory` / `Decoder` / `Present` seam traits
//! here for a planned libwebrtc implementation. That implementation (`media_macos`) never grew
//! past one experimental impl per trait and was retired behind ADR-0002's provisional GStreamer
//! selection (issue #219); the traits went with it; see `spike/libwebrtc-media-macos/media.rs`
//! for the snapshot as it stood.

/// Errors a media engine may surface. Kept minimal and stringly at the seam — the concrete
/// engines own their richer internal error types.
#[derive(Debug, thiserror::Error)]
pub enum MediaError {
    /// The transport failed to set up or carry the WebRTC session.
    #[error("transport error: {0}")]
    Transport(String),
    /// Presentation (surface acquire / submit) failed.
    #[error("present error: {0}")]
    Present(String),
}
