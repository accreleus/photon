//! The candidate-neutral Apple presentation seam.
//!
//! ## Role
//!
//! Both media candidates — the GStreamer engine (`media_gstreamer`) and the libwebrtc
//! comparator (`media_macos`) — hand decoded frames to the *same* [`MetalSink`]. That makes this
//! module the place where the spec's zero-copy gate is either satisfied or lost, independent of
//! which engine produced the frame.
//!
//! ## Two currencies, counted separately (MED-02)
//!
//! [`FrameSurface`] has exactly two variants and the difference between them is the whole point:
//!
//! * [`FrameSurface::CvPixelBuffer`] — a **retained, IOSurface-backed `CVPixelBuffer`** straight
//!   out of VideoToolbox. The render path binds Y and UV `MTLTexture`s over that same IOSurface
//!   through a `CVMetalTextureCache`, so no plane byte ever crosses the CPU. This is the native
//!   path and it reports `cpu_copies == 0`.
//! * [`FrameSurface::Pixels`] — tightly-packed CPU byte planes ([`FramePixels`]). This is the
//!   **explicit software fallback**: it exists because libwebrtc 0.3.37 hands the application
//!   already-downconverted planes rather than a native buffer, and because a decoder that does not
//!   produce a `CVPixelBuffer` must still display. Every frame on this path is a real full-frame
//!   CPU copy and [`PresentOutcome::cpu_copies`] says how many.
//!
//! A caller must never guess which path ran: [`MetalSink::upload`] returns the copy count it
//! actually performed, and that number is what the `FullFrameCpuCopies` metric carries. A
//! zero-copy claim is therefore falsifiable from the emitted evidence alone.
//!
//! ## Colorimetry and bit depth travel with the frame
//!
//! [`FrameColorimetry`] carries the matrix, range, transfer function and bit depth read from the
//! decoder's caps rather than being assumed. The render path builds its YUV→RGB coefficients from
//! it, so 10-bit (P010) and BT.2020 frames are converted with the right matrix instead of being
//! forced through hard-coded 8-bit BT.709 constants (MED-09).
//!
//! ## Timestamps travel with the frame
//!
//! [`FrameTimings`] carries the decoder-exit instant, the enqueue instant, and — when the sender's
//! always-on `abs-capture-time` RTP header extension was present — the capture wall clock. That is
//! what lets `FrameAgeMs`, `QueueToPresentMs` and `GlassToGlassMs` be measured at the point of
//! presentation rather than inferred.

#[cfg(feature = "media-macos")]
use libwebrtc::prelude::{BoxVideoFrame, VideoBuffer};

use std::time::Instant;

use crate::media::MediaError;
#[cfg(feature = "media-macos")]
use crate::media::Present;

use objc2_core_foundation::CFRetained;
use objc2_core_video::{
    CVPixelBuffer, CVPixelBufferGetHeight, CVPixelBufferGetPixelFormatType, CVPixelBufferGetWidth,
};

/// A decoded frame unpacked into the plane layout a Metal texture upload expects.
///
/// Both variants are tightly packed (stride == width for luma, stride == chroma_width for the
/// chroma planes), so the shell can `replaceRegion:` straight into `MTLTexture`s without
/// re-striding on the GPU thread.
///
/// This is the **software fallback** currency. Producing one costs at least one full-frame CPU
/// pass; see the module docs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FramePixels {
    /// Planar 4:2:0, three planes (Y, U, V). Chroma planes are width/2 × height/2.
    I420 {
        /// Luma width in pixels.
        width: u32,
        /// Luma height in pixels.
        height: u32,
        /// Y plane, `width * height` bytes.
        y: Vec<u8>,
        /// U plane, `(width/2) * (height/2)` bytes.
        u: Vec<u8>,
        /// V plane, `(width/2) * (height/2)` bytes.
        v: Vec<u8>,
    },
    /// Semi-planar 4:2:0, two planes (Y, interleaved UV). The native VideoToolbox output.
    Nv12 {
        /// Luma width in pixels.
        width: u32,
        /// Luma height in pixels.
        height: u32,
        /// Y plane, `width * height` bytes.
        y: Vec<u8>,
        /// Interleaved UV plane, `(width/2) * (height/2) * 2` bytes.
        uv: Vec<u8>,
    },
}

impl FramePixels {
    /// Decoded luma dimensions.
    pub fn dims(&self) -> (u32, u32) {
        match self {
            FramePixels::I420 { width, height, .. } | FramePixels::Nv12 { width, height, .. } => {
                (*width, *height)
            }
        }
    }
}

/// A retained, IOSurface-backed `CVPixelBuffer` moved from the decode thread to the present
/// thread without touching its pixels.
///
/// Holding the `CVPixelBuffer` (rather than the `GstBuffer` that carried it) is deliberate: the
/// pixel buffer owns the IOSurface and is independently reference counted, so the GStreamer sample
/// can be released as soon as the appsink callback returns while the surface stays alive until the
/// GPU is done with it.
pub struct CvPixelBufferFrame {
    buffer: CFRetained<CVPixelBuffer>,
    width: u32,
    height: u32,
}

// SAFETY: `CVPixelBuffer` is a Core Foundation type whose reference count is atomic, and this
// wrapper hands out only `&CVPixelBuffer` to a single owner at a time (the pacer's latest-wins slot
// moves it, it is never shared). Reading an IOSurface-backed pixel buffer from a thread other than
// the one that produced it is the documented VideoToolbox → Metal handoff.
unsafe impl Send for CvPixelBufferFrame {}

impl CvPixelBufferFrame {
    /// Adopt an already-retained (+1) pixel buffer.
    pub fn from_retained(buffer: CFRetained<CVPixelBuffer>) -> Self {
        let width = CVPixelBufferGetWidth(&buffer) as u32;
        let height = CVPixelBufferGetHeight(&buffer) as u32;
        CvPixelBufferFrame {
            buffer,
            width,
            height,
        }
    }

    /// Borrow the underlying pixel buffer (for `CVMetalTextureCache` binding).
    pub fn buffer(&self) -> &CVPixelBuffer {
        &self.buffer
    }

    /// Luma dimensions in pixels.
    pub fn dims(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    /// The Core Video pixel format (`OSType`, e.g. `'420v'` / `'x420'`).
    pub fn pixel_format(&self) -> u32 {
        CVPixelBufferGetPixelFormatType(&self.buffer) as u32
    }
}

impl std::fmt::Debug for CvPixelBufferFrame {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CvPixelBufferFrame")
            .field("width", &self.width)
            .field("height", &self.height)
            .field("pixel_format", &self.pixel_format())
            .finish()
    }
}

/// Where a frame's pixels live when it reaches the presentation adapter.
#[derive(Debug)]
pub enum FrameSurface {
    /// Native, zero-copy: an IOSurface-backed `CVPixelBuffer` the GPU reads in place.
    CvPixelBuffer(CvPixelBufferFrame),
    /// Software fallback: CPU byte planes. Each frame here cost real full-frame copies.
    Pixels(FramePixels),
}

impl FrameSurface {
    /// Luma dimensions in pixels.
    pub fn dims(&self) -> (u32, u32) {
        match self {
            FrameSurface::CvPixelBuffer(frame) => frame.dims(),
            FrameSurface::Pixels(pixels) => pixels.dims(),
        }
    }

    /// Whether this frame reached presentation without a full-frame CPU pass.
    pub fn is_zero_copy(&self) -> bool {
        matches!(self, FrameSurface::CvPixelBuffer(_))
    }
}

/// YUV→RGB matrix identity, read from the decoder's caps rather than assumed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ColorMatrix {
    /// ITU-R BT.601 (SD).
    Bt601,
    /// SMPTE 240M. Close to BT.601 but not identical (Kr 0.212 / Kb 0.087 against 0.299 / 0.114),
    /// so it gets its own luma weights rather than being folded into BT.601.
    Smpte240m,
    /// ITU-R BT.709 (HD) — what Quasar's H.264/HEVC encode targets today.
    #[default]
    Bt709,
    /// ITU-R BT.2020 non-constant luminance (UHD / HDR).
    Bt2020,
}

/// Whether luma/chroma occupy the full code range or the studio ("limited"/"video") range.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ColorRange {
    /// Y in [16,235], chroma in [16,240] at 8 bits — the streaming default.
    #[default]
    Limited,
    /// Y and chroma span the whole code range.
    Full,
}

/// Transfer characteristic. Carried so an HDR frame is recognisable even before tone mapping
/// exists; the render path currently converts SDR and marks HDR transfers in the frame log.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ColorTransfer {
    /// SDR (BT.709 / sRGB-like) gamma.
    #[default]
    Sdr,
    /// SMPTE ST 2084 (PQ).
    Pq,
    /// ARIB STD-B67 (HLG).
    Hlg,
}

/// Everything the render path needs to convert a frame correctly.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrameColorimetry {
    /// YUV→RGB matrix identity.
    pub matrix: ColorMatrix,
    /// Code range of the luma/chroma samples.
    pub range: ColorRange,
    /// Transfer characteristic (SDR / PQ / HLG).
    pub transfer: ColorTransfer,
    /// Bits per component actually carried by the samples (8 for NV12, 10 for P010).
    pub bit_depth: u8,
}

impl Default for FrameColorimetry {
    fn default() -> Self {
        FrameColorimetry {
            matrix: ColorMatrix::Bt709,
            range: ColorRange::Limited,
            transfer: ColorTransfer::Sdr,
            bit_depth: 8,
        }
    }
}

impl FrameColorimetry {
    /// Whether this frame carries an HDR transfer function.
    pub fn is_hdr(&self) -> bool {
        matches!(self.transfer, ColorTransfer::Pq | ColorTransfer::Hlg)
    }
}

/// Per-frame timestamps carried from the decoder to the drawable.
///
/// `decoded_at` and `queued_at` are local monotonic instants; `capture_ntp64` is the **sender's**
/// wall clock in NTP-64 (UQ32.32) form, taken from the `abs-capture-time` RTP header extension the
/// node agent stamps on every video packet. It is `None` when the extension was absent.
#[derive(Debug, Clone, Copy)]
pub struct FrameTimings {
    /// When the frame left the hardware decoder's src pad.
    pub decoded_at: Instant,
    /// When the frame was placed in the present queue.
    pub queued_at: Instant,
    /// Sender capture wall clock, NTP-64, if the RTP header extension carried one.
    pub capture_ntp64: Option<u64>,
}

impl Default for FrameTimings {
    fn default() -> Self {
        let now = Instant::now();
        FrameTimings {
            decoded_at: now,
            queued_at: now,
            capture_ntp64: None,
        }
    }
}

/// One frame on its way to the drawable: pixels (native or software), how to convert them, and
/// when they happened.
#[derive(Debug)]
pub struct PresentFrame {
    /// Where the pixels live.
    pub surface: FrameSurface,
    /// How to convert them.
    pub colorimetry: FrameColorimetry,
    /// When they happened.
    pub timings: FrameTimings,
}

impl PresentFrame {
    /// Wrap CPU planes with default (BT.709 limited, 8-bit) colorimetry and `now` timings. Used by
    /// the libwebrtc comparator, which has neither caps colorimetry nor an RTP capture time.
    pub fn from_pixels(pixels: FramePixels) -> Self {
        PresentFrame {
            surface: FrameSurface::Pixels(pixels),
            colorimetry: FrameColorimetry::default(),
            timings: FrameTimings::default(),
        }
    }

    /// Luma dimensions in pixels.
    pub fn dims(&self) -> (u32, u32) {
        self.surface.dims()
    }
}

/// What a sink actually did with one frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PresentOutcome {
    /// Every full-frame CPU pass this frame cost — `0` on the native `CVPixelBuffer` path. On the
    /// software path a plane is touched twice (the stride→tight repack, then the `replaceRegion`
    /// upload), and the CPU convert adds a whole-frame BGRA pass plus a staging upload. This is
    /// the number `FullFrameCpuCopies` carries, so the zero-copy gate is decided by measurement
    /// rather than by claim.
    pub cpu_copies: u32,
    /// `true` when nothing was submitted — a degenerate frame the sink declined. A skipped frame
    /// is not a zero-copy success and must not be counted as a presented frame.
    pub skipped: bool,
    /// Set when the surface's own sample layout disagreed with what the decoder's caps declared.
    /// The surface is authoritative (it is what the GPU samples), so the frame is still presented
    /// correctly; the disagreement is reported because it means one of the two is lying.
    pub mismatch: Option<SurfaceMismatch>,
}

impl PresentOutcome {
    /// A frame that reached the drawable without any full-frame CPU pass.
    pub const ZERO_COPY: PresentOutcome = PresentOutcome {
        cpu_copies: 0,
        skipped: false,
        mismatch: None,
    };

    /// Nothing was submitted for this frame.
    pub const SKIPPED: PresentOutcome = PresentOutcome {
        cpu_copies: 0,
        skipped: true,
        mismatch: None,
    };

    /// A frame that reached the drawable after `cpu_copies` full-frame CPU passes.
    pub const fn with_copies(cpu_copies: u32) -> Self {
        PresentOutcome {
            cpu_copies,
            skipped: false,
            mismatch: None,
        }
    }
}

/// A disagreement between what the decoder's caps declared and what the IOSurface actually holds.
///
/// The IOSurface is ground truth: it is the memory the GPU samples, and its Core Video format code
/// fixes both the sample width and the code range. Caps are a description of it, and a description
/// can be wrong — a decoder that negotiates `NV12` but hands back a `'420f'` full-range surface
/// would otherwise be rendered with limited-range constants and come out washed out, with nothing
/// in the evidence saying why.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SurfaceMismatch {
    /// Bits per component differ. `surface` is what will actually be sampled.
    BitDepth { surface: u8, caps: u8 },
    /// Code range differs. `surface` is what the conversion will actually use.
    Range {
        surface: ColorRange,
        caps: ColorRange,
    },
}

/// One on-screen presentation, reported from Core Animation's presented handler.
#[derive(Debug, Clone, Copy)]
pub struct PresentedSample {
    /// `CAMetalDrawable.presentedTime` in the CoreAnimation media-time domain (seconds).
    /// `0.0` means the drawable was skipped and never scanned out.
    pub presented_time_s: f64,
    /// The sender capture wall clock this frame carried, if any (for glass-to-glass).
    pub capture_ntp64: Option<u64>,
}

/// Receives on-screen presentation timing asynchronously, after the drawable is scanned out.
///
/// This is the only honest source for present cadence: [`MetalSink::upload`] returns after
/// `commit()`, which is an asynchronous submit, so intervals measured around it are submit cadence
/// (MED-14). Implementations must be cheap and non-blocking — the handler runs on a Core Animation
/// callback thread.
pub trait PresentedObserver: Send + Sync {
    /// One drawable finished being presented.
    fn on_presented(&self, sample: PresentedSample);
}

/// The GPU surface the Metal present path uploads into.
///
/// The `media_macos`/`media_gstreamer` engines share one implementation
/// ([`super::metal_render::CaMetalLayerSink`]); [`NullMetalSink`] keeps the path exercisable
/// headless.
pub trait MetalSink: Send {
    /// Present one frame, returning what it cost. An error surfaces as [`MediaError::Present`].
    fn upload(&mut self, frame: &PresentFrame) -> Result<PresentOutcome, MediaError>;

    /// Install (or replace) the on-screen presentation observer. The default is a no-op for sinks
    /// that cannot observe scanout (e.g. the headless sink).
    fn set_presented_observer(&mut self, _observer: std::sync::Arc<dyn PresentedObserver>) {}

    /// Reconfigure for a new drawable size / backing scale after the shell rebound its layer
    /// (`NativeSurface::generation` changed). The default is a no-op.
    fn reconfigure_surface(&mut self, _width_px: u32, _height_px: u32) {}

    /// Whether this sink can present a [`FrameSurface::CvPixelBuffer`] without copying it.
    ///
    /// The engine asks once, before the decode branch is built, so it knows whether to hand over a
    /// native surface or to produce [`FramePixels`]. A sink that answers `false` and is then given
    /// a native surface would have to map it — which is exactly the copy this seam exists to avoid
    /// — so the engine must not guess.
    fn accepts_native_surface(&self) -> bool {
        true
    }

    /// Whether this sink will report scanout times through [`Self::set_presented_observer`].
    ///
    /// Asked so the engine knows whether a scanout-timed first frame is still *coming*. At the
    /// moment a frame is submitted there is by definition no scanout reading for it yet, so a
    /// sink that will produce one must not have its first frame published from the submit clock —
    /// that would label a time-to-glass measurement with a time that is not one. A sink that will
    /// never report scanout has no such reading to wait for, and publishing at the frame is the
    /// only way its short sessions get measured at all (accreleus/photon#153).
    ///
    /// Defaults to `false`: a sink that does not override [`Self::set_presented_observer`] cannot
    /// report anything.
    fn reports_scanout(&self) -> bool {
        false
    }

    /// A snapshot of the real presentation surface, for the `photon-present:` per-second
    /// diagnostic (NCR present-path instrumentation). Defaults to "no real surface attached",
    /// which is the honest answer for [`NullMetalSink`] and any future headless sink — a silent
    /// default here is what makes a session that never attached a real `CAMetalLayer` (e.g. an
    /// `Attach` that raced ahead of the shell's `attach_metal_layer` call and configured against
    /// the placeholder headless surface) show up as `attached=false` in the log instead of being
    /// indistinguishable from a healthy run.
    fn surface_diagnostics(&self) -> SurfaceDiagnostics {
        SurfaceDiagnostics::default()
    }
}

/// Forward every method to the boxed sink. What lets the present worker hold "whichever concrete
/// sink is live right now" as one variable it can reassign (`NullMetalSink` today,
/// `CaMetalLayerSink` after a runtime rebind, both behind the same `Box<dyn MetalSink>`) instead of
/// being fixed to one concrete type for the worker's whole lifetime.
impl MetalSink for Box<dyn MetalSink> {
    fn upload(&mut self, frame: &PresentFrame) -> Result<PresentOutcome, MediaError> {
        (**self).upload(frame)
    }

    fn set_presented_observer(&mut self, observer: std::sync::Arc<dyn PresentedObserver>) {
        (**self).set_presented_observer(observer);
    }

    fn reconfigure_surface(&mut self, width_px: u32, height_px: u32) {
        (**self).reconfigure_surface(width_px, height_px);
    }

    fn accepts_native_surface(&self) -> bool {
        (**self).accepts_native_surface()
    }

    fn reports_scanout(&self) -> bool {
        (**self).reports_scanout()
    }

    fn surface_diagnostics(&self) -> SurfaceDiagnostics {
        (**self).surface_diagnostics()
    }
}

/// One second's worth of real-surface state, read by the present worker for the
/// `photon-present:` diagnostic line. See [`MetalSink::surface_diagnostics`].
#[derive(Debug, Clone, Copy, Default)]
pub struct SurfaceDiagnostics {
    /// Whether a real platform surface (a `CAMetalLayer`, not the headless placeholder) is bound.
    pub attached: bool,
    /// The surface's current `drawableSize`, in backing pixels.
    pub drawable_size: (u32, u32),
    /// The surface's pixel format, as a short human-readable label (e.g. `"bgra8unorm"`).
    pub pixel_format: &'static str,
    /// The surface's `contentsScale`.
    pub contents_scale: f64,
    /// Drawables successfully acquired via `nextDrawable()` since the sink was built.
    pub drawables_acquired: u64,
    /// Drawables presented (committed) since the sink was built.
    pub drawables_presented: u64,
    /// Times `nextDrawable()` returned `nil` (pool exhausted / acquire timeout) since the sink
    /// was built.
    pub drawable_acquire_timeouts: u64,
}

/// A no-op [`MetalSink`] for the headless build: counts uploads, drops the pixels.
#[derive(Debug, Default)]
pub struct NullMetalSink {
    /// Number of frames "presented" (uploaded) so far.
    pub presented: u64,
    /// Number of frames that arrived on the native zero-copy path.
    pub zero_copy: u64,
    /// Last surface reconfiguration the sink was told about, if any.
    pub reconfigured_to: Option<(u32, u32)>,
}

impl MetalSink for NullMetalSink {
    fn upload(&mut self, frame: &PresentFrame) -> Result<PresentOutcome, MediaError> {
        self.presented += 1;
        if frame.surface.is_zero_copy() {
            self.zero_copy += 1;
            Ok(PresentOutcome::ZERO_COPY)
        } else {
            // The headless sink drops the planes rather than uploading them, so the only passes
            // this frame cost are the repacks that already happened to produce `FramePixels`.
            Ok(PresentOutcome::with_copies(plane_repack_passes(frame)))
        }
    }

    fn reconfigure_surface(&mut self, width_px: u32, height_px: u32) {
        self.reconfigured_to = Some((width_px, height_px));
    }
}

/// How many planes a software-path frame carries, i.e. how many stride→tight repack passes
/// producing it already cost. The native path never calls this.
///
/// This is *not* the full copy count: the caller adds whatever passes it performs itself (a
/// `replaceRegion` upload per plane on the GPU path, or a whole-frame convert plus one staging
/// upload on the CPU path). See [`PresentOutcome::cpu_copies`].
pub fn plane_repack_passes(frame: &PresentFrame) -> u32 {
    match &frame.surface {
        FrameSurface::CvPixelBuffer(_) => 0,
        FrameSurface::Pixels(FramePixels::I420 { .. }) => 3,
        FrameSurface::Pixels(FramePixels::Nv12 { .. }) => 2,
    }
}

/// Unpack a libwebrtc decoded frame into tightly-packed I420 planes for a Metal upload.
///
/// libwebrtc 0.3.37 hands the application already-downconverted I420/NV12 CPU planes rather than a
/// `VideoBufferType::Native` `CVPixelBuffer`, so the comparator cannot reach
/// [`FrameSurface::CvPixelBuffer`] and stays on the software fallback by construction. The
/// GStreamer engine does reach it; that asymmetry is a property of the binding, not of this seam.
#[cfg(feature = "media-macos")]
pub fn unpack_frame(frame: &BoxVideoFrame) -> FramePixels {
    let buffer: &dyn VideoBuffer = frame.buffer.as_ref();
    let width = buffer.width();
    let height = buffer.height();
    let i420 = buffer.to_i420();
    i420_to_packed(width, height, &i420)
}

/// Repack an `I420Buffer` (which may be strided) into tightly-packed Y/U/V planes.
#[cfg(feature = "media-macos")]
fn i420_to_packed(width: u32, height: u32, i420: &libwebrtc::prelude::I420Buffer) -> FramePixels {
    let (sy, su, sv) = i420.strides();
    let (dy, du, dv) = i420.data();
    let cw = width.div_ceil(2);
    let ch = height.div_ceil(2);
    FramePixels::I420 {
        width,
        height,
        y: tight_pack(dy, sy, width, height),
        u: tight_pack(du, su, cw, ch),
        v: tight_pack(dv, sv, cw, ch),
    }
}

/// Copy `rows` rows of `width` bytes out of a strided source plane into a tight `width*rows` buf.
#[cfg(feature = "media-macos")]
fn tight_pack(src: &[u8], stride: u32, width: u32, rows: u32) -> Vec<u8> {
    let stride = stride as usize;
    let width = width as usize;
    let mut out = Vec::with_capacity(width * rows as usize);
    for r in 0..rows as usize {
        let start = r * stride;
        let end = start + width;
        if end <= src.len() {
            out.extend_from_slice(&src[start..end]);
        } else {
            // Defensive: a short source plane (shouldn't happen) is zero-padded rather than
            // panicking on a render-thread frame.
            out.resize(width * (r + 1), 0);
        }
    }
    out
}

/// **Seam 3 — Metal present.** Unpacks each decoded frame and hands it to a [`MetalSink`].
#[cfg(feature = "media-macos")]
pub struct MetalPresent<S: MetalSink> {
    sink: S,
}

#[cfg(feature = "media-macos")]
impl<S: MetalSink> MetalPresent<S> {
    /// Wrap a [`MetalSink`] as a [`Present`] surface.
    pub fn new(sink: S) -> Self {
        MetalPresent { sink }
    }

    /// Borrow the underlying sink (e.g. to read [`NullMetalSink::presented`]).
    pub fn sink(&self) -> &S {
        &self.sink
    }
}

#[cfg(feature = "media-macos")]
impl<S: MetalSink> Present for MetalPresent<S> {
    type Frame = BoxVideoFrame;

    fn present(&mut self, frame: Self::Frame) -> Result<(), MediaError> {
        let pixels = unpack_frame(&frame);
        self.sink.upload(&PresentFrame::from_pixels(pixels))?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A sink that cannot report scanout must say so, and the one that can must too.
    ///
    /// The engine publishes the first frame at submit time only for a sink that will never
    /// produce a scanout reading. Getting this backwards would either label a display run's
    /// time-to-glass with a submit time, or leave a headless run's short sessions unmeasured —
    /// the two failures #153 sits between.
    #[test]
    fn a_headless_sink_reports_no_scanout() {
        assert!(
            !NullMetalSink::default().reports_scanout(),
            "the headless sink installs no presented handler, so nothing will ever time a scanout"
        );
    }

    fn nv12(w: u32, h: u32) -> FramePixels {
        FramePixels::Nv12 {
            width: w,
            height: h,
            y: vec![128; (w * h) as usize],
            uv: vec![128; (w * h / 2) as usize],
        }
    }

    #[test]
    fn software_path_reports_one_repack_pass_per_plane() {
        let frame = PresentFrame::from_pixels(nv12(16, 8));
        assert_eq!(plane_repack_passes(&frame), 2);
        assert!(!frame.surface.is_zero_copy());

        let i420 = PresentFrame::from_pixels(FramePixels::I420 {
            width: 16,
            height: 8,
            y: vec![0; 128],
            u: vec![0; 32],
            v: vec![0; 32],
        });
        assert_eq!(plane_repack_passes(&i420), 3);
    }

    #[test]
    fn a_skipped_frame_is_not_a_zero_copy_success() {
        // Both have `cpu_copies == 0`, and conflating them would let a session that presented
        // nothing at all report a clean zero-copy run.
        const { assert!(PresentOutcome::SKIPPED.skipped) };
        const { assert!(!PresentOutcome::ZERO_COPY.skipped) };
        assert_ne!(PresentOutcome::SKIPPED, PresentOutcome::ZERO_COPY);
    }

    #[test]
    fn null_sink_counts_software_copies_and_reconfiguration() {
        let mut sink = NullMetalSink::default();
        let outcome = sink
            .upload(&PresentFrame::from_pixels(nv12(16, 8)))
            .unwrap();
        assert_eq!(outcome.cpu_copies, 2);
        assert!(!outcome.skipped);
        assert_eq!(sink.presented, 1);
        assert_eq!(sink.zero_copy, 0);

        sink.reconfigure_surface(1920, 1080);
        assert_eq!(sink.reconfigured_to, Some((1920, 1080)));
    }

    #[test]
    fn default_colorimetry_is_sdr_bt709_limited_8bit() {
        let c = FrameColorimetry::default();
        assert_eq!(c.matrix, ColorMatrix::Bt709);
        assert_eq!(c.range, ColorRange::Limited);
        assert_eq!(c.bit_depth, 8);
        assert!(!c.is_hdr());
    }

    #[test]
    fn hdr_transfers_are_flagged() {
        for transfer in [ColorTransfer::Pq, ColorTransfer::Hlg] {
            let c = FrameColorimetry {
                transfer,
                ..FrameColorimetry::default()
            };
            assert!(c.is_hdr(), "{transfer:?} must be flagged HDR");
        }
    }
}

#[cfg(all(test, feature = "media-macos"))]
mod libwebrtc_tests {
    use super::*;
    use libwebrtc::prelude::{I420Buffer, VideoFrame, VideoRotation};

    /// Build a tiny solid I420 frame so the unpack path can be exercised GPU-free.
    fn solid_i420_frame(w: u32, h: u32) -> BoxVideoFrame {
        let buf = I420Buffer::new(w, h);
        VideoFrame::new(VideoRotation::VideoRotation0, Box::new(buf) as _)
    }

    #[test]
    fn unpack_yields_tight_planes() {
        let frame = solid_i420_frame(16, 8);
        let px = unpack_frame(&frame);
        match px {
            FramePixels::I420 {
                width,
                height,
                y,
                u,
                v,
            } => {
                assert_eq!((width, height), (16, 8));
                assert_eq!(y.len(), 16 * 8);
                assert_eq!(u.len(), 8 * 4);
                assert_eq!(v.len(), 8 * 4);
            }
            other => panic!("expected I420, got {other:?}"),
        }
    }

    #[test]
    fn metal_present_counts_uploads_via_null_sink() {
        let mut present = MetalPresent::new(NullMetalSink::default());
        present.present(solid_i420_frame(16, 8)).unwrap();
        present.present(solid_i420_frame(16, 8)).unwrap();
        assert_eq!(present.sink().presented, 2);
        // The comparator can only reach the software fallback (libwebrtc hands over CPU planes).
        assert_eq!(present.sink().zero_copy, 0);
    }
}
