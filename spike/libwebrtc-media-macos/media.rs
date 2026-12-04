//! Media seams — trait declarations only (no implementations).
//!
//! The media path is the one part of the core that is *not* platform-independent: it needs
//! libwebrtc, a hardware H.264 decoder, and a GPU surface, all of which differ per platform.
//! P9-04 therefore declares the three seams as traits; the implementations land in **P9-05**
//! (libwebrtc + VideoToolbox + Metal on macOS first). There is deliberately **no libwebrtc
//! dependency in this crate** — these are pure interface declarations.
//!
//! The three seams, mirroring the spike's findings (`spike/native-client/GATE-RESULT.md`):
//!
//! 1. [`Transport`] — the WebRTC answerer wiring. The implementation drives a real
//!    `PeerConnection` (LiveKit prebuilt libwebrtc, GO per P9-03) from the
//!    [`crate::signaling::SignalingAction`]s the [`crate::signaling::SignalingDriver`] emits,
//!    and surfaces incoming media to the [`Decode`] seam.
//!
//! 2. [`DecoderFactory`] / [`Decoder`] — H.264 decode. **This is our own factory seam, not
//!    libwebrtc's.** P9-03 (GATE-RESULT Axis 3) found libwebrtc 0.3.37 exposes **no**
//!    `VideoDecoderFactory` injection point — `PeerConnectionFactory::default()` takes no
//!    args and the crate owns decode via its built-in VideoToolbox factory. So an
//!    FFmpeg-later path (HEVC/AV1/Linux) cannot one-line-swap libwebrtc's factory; it must tap
//!    frames at the binding boundary and decode outside libwebrtc. We model that as *our*
//!    [`DecoderFactory`] injection seam, kept independent of libwebrtc's (absent) one.
//!
//! 3. [`Present`] — the GPU presentation surface (Metal on Apple, etc.): hand decoded frames
//!    to a swapchain/layer for display.
//!
//! All three are `Send`-friendly object-safe traits so a platform shell can box an
//! implementation and inject it into the core. Concrete frame/buffer types are left abstract
//! (associated types) so each platform can use its native zero-copy representation.

use crate::signaling::{LocalEvent, SignalingAction};
use crate::wire::SignalingFrame;

/// The codec of a decodable stream. H.264 is the only launchable codec today
/// (`native-client.md`: HEVC/AV1 are forward-data placeholders); declared as an enum so the
/// decode seam is stable as later codecs land.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Codec {
    /// H.264 / AVC — the only codec the server emits today.
    H264,
    /// H.265 / HEVC — placeholder (`native-client.md` `CodecFuture`).
    Hevc,
    /// AV1 — placeholder (the planned future rung).
    Av1,
}

/// Parameters describing the stream a [`Decoder`] is being created for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecoderConfig {
    /// The stream codec.
    pub codec: Codec,
    /// Coded width in pixels (best-effort hint; the bitstream is authoritative).
    pub width: u32,
    /// Coded height in pixels (best-effort hint).
    pub height: u32,
}

/// Errors a media-seam implementation may surface. Kept minimal and stringly at the seam — the
/// concrete P9-05 impls own their richer internal error types.
#[derive(Debug, thiserror::Error)]
pub enum MediaError {
    /// The transport failed to set up or carry the WebRTC session.
    #[error("transport error: {0}")]
    Transport(String),
    /// No decoder is available for the requested [`DecoderConfig`].
    #[error("no decoder for {0:?}")]
    UnsupportedCodec(Codec),
    /// A decode step failed.
    #[error("decode error: {0}")]
    Decode(String),
    /// Presentation (surface acquire / submit) failed.
    #[error("present error: {0}")]
    Present(String),
}

/// **Seam 1 — WebRTC transport (answerer wiring).**
///
/// The implementation (P9-05) owns the libwebrtc `PeerConnection`. The core drives it with the
/// [`SignalingAction`]s from the [`crate::signaling::SignalingDriver`]; the transport reports
/// engine-originated [`LocalEvent`]s (answer created, local ICE) and inbound
/// [`SignalingFrame`]s back so the driver can advance. This trait keeps the handshake logic
/// (pure, in [`crate::signaling`]) separate from the libwebrtc wiring (impure, P9-05).
pub trait Transport: Send {
    /// Perform one [`SignalingAction`] against the live peer connection / socket.
    fn apply(&mut self, action: SignalingAction) -> Result<(), MediaError>;

    /// Poll for the next engine-originated local event (answer/ICE), if any is ready.
    fn poll_local_event(&mut self) -> Option<LocalEvent>;

    /// Poll for the next inbound signaling message from the WebSocket, if any is ready.
    fn poll_inbound(&mut self) -> Option<SignalingFrame>;
}

/// **Seam 2a — decoder factory (our own injection seam).**
///
/// Injected by the platform shell so the core can construct a [`Decoder`] for the negotiated
/// stream without depending on any specific decode backend. This is the seam P9-03 found
/// libwebrtc does *not* provide; see the module docs.
pub trait DecoderFactory: Send {
    /// The concrete decoder this factory builds.
    type Decoder: Decoder;

    /// Create a decoder for the given stream, or fail if the codec is unsupported.
    fn create(&self, config: &DecoderConfig) -> Result<Self::Decoder, MediaError>;
}

/// **Seam 2b — H.264 (and later HEVC/AV1) decode.**
///
/// Consumes encoded access units and yields decoded frames in the platform's native buffer
/// representation (associated [`Decoder::Frame`], e.g. a `CVPixelBuffer` on Apple) so the
/// decode → present hop can stay zero-copy.
pub trait Decoder: Send {
    /// The platform's decoded-frame representation (e.g. a VideoToolbox pixel buffer handle).
    type Frame;

    /// Submit one encoded access unit; returns a decoded frame when one is ready.
    fn decode(&mut self, encoded: &[u8]) -> Result<Option<Self::Frame>, MediaError>;
}

/// **Seam 3 — GPU presentation surface.**
///
/// Hands a decoded frame to the platform's swapchain / layer (Metal `CAMetalLayer` on Apple,
/// etc.) for display. Generic over the [`Decoder::Frame`] type a paired decoder produces.
pub trait Present: Send {
    /// The frame type this surface accepts (matches the paired [`Decoder::Frame`]).
    type Frame;

    /// Present one decoded frame.
    fn present(&mut self, frame: Self::Frame) -> Result<(), MediaError>;
}
