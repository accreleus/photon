//! The shared `CAMetalLayer` present surface for the GStreamer media engine.
//!
//! ## Role
//!
//! This is the one place decoded frames become pixels on the panel. The GStreamer engine
//! (`media_gstreamer`) drives it through [`MetalSink`], so a copy-path or colorimetry difference
//! measured here belongs to the engine that fed it, not to the presentation adapter.
//!
//! The Swift shell mounts an `NSView` whose backing layer is a `CAMetalLayer`, then hands the
//! layer down by raw pointer (`MediaSession.attach_metal_layer`). Rust retains it and renders into
//! it; Swift owns only the view hierarchy.
//!
//! ## Three render paths, and which one is the zero-copy gate
//!
//! 1. **Native (`CVMetalTextureCache`)** — the frame arrived as
//!    [`FrameSurface::CvPixelBuffer`]: an IOSurface-backed `CVPixelBuffer` straight out of
//!    VideoToolbox. `CVMetalTextureCacheCreateTextureFromImage` binds a luma and a chroma
//!    `MTLTexture` **over that same IOSurface**, and the fragment shader samples them directly into
//!    the drawable. No plane byte is mapped, read back or uploaded, so this path reports
//!    `cpu_copies == 0` and is what the spec's zero-copy gate is measured on.
//! 2. **Software planes on the GPU** — the frame arrived as [`FrameSurface::Pixels`], the
//!    explicit software fallback for a decoder that cannot hand back a native `CVPixelBuffer`.
//!    The planes are `replaceRegion`-uploaded into `shared` textures and the same shader runs.
//!    Every such frame is counted as real copies.
//! 3. **CPU convert** — YUV→BGRA on the CPU into a staging texture, then a blit. This is the
//!    verified-correct reference implementation and an **explicit** operator choice
//!    (`QUASAR_GPU_CONVERT=off`); it is *not* a silent fallback. A GPU pipeline that fails to build
//!    is a hard error (MED-09), because a candidate that quietly degrades to a CPU convert would
//!    report a copy count that no longer describes the shipped path.
//!
//! ## Colorimetry comes from the frame, not from a constant
//!
//! The YUV→RGB coefficients are derived per frame from [`FrameColorimetry`] — matrix (BT.601 /
//! BT.709 / BT.2020), range (limited / full) and bit depth (8-bit NV12 or 10-bit P010) — and pushed
//! to the shader as a small uniform. The 10-bit path selects `R16Unorm`/`RG16Unorm` textures and
//! scales samples out of P010's high-bit-aligned storage. The BT.709 limited-range constants remain the
//! reference the tests pin that derivation to, so a refactor cannot silently shift every frame's
//! colors.
//!
//! ## Present cadence is read at scanout
//!
//! [`MetalSink::upload`] returns after `commit()`, which is an asynchronous submit — intervals
//! measured around it are submit cadence, not on-screen cadence (MED-14). Every drawable therefore
//! carries an `addPresentedHandler:` block that reports `CAMetalDrawable.presentedTime` to the
//! installed [`PresentedObserver`]; that is the number `PresentIntervalMs` and `GlassToGlassMs` are
//! computed from.
//!
//! ## Drawable sizing
//!
//! `drawableSize` is pinned to the **presentation surface's own backing pixel size** —
//! `bounds × contentsScale`, read straight off the `CAMetalLayer` — never to the decoded frame's
//! resolution. It is set once at bind and resynced on every [`MetalSink::reconfigure_surface`]
//! (a fullscreen toggle, a display-scale change, or a runtime sink rebind), which also rebuilds
//! the texture cache. A frame's own dimensions never touch `drawableSize`: Core Animation is
//! handed a drawable that already matches the panel 1:1, so it does no image scaling of its own
//! (`contentsGravity = .resizeAspect` on the Swift side is a defensive no-op once the sizes agree,
//! not the mechanism). Aspect-correct fit — letterboxing a frame whose aspect ratio differs from
//! the surface's — is done in the vertex shader instead: [`FitScale::for_frame`] scales the
//! fit quad to a centered sub-rectangle of the drawable, so the one CPU-side resize that
//! ever touches the pixels is the source decode, not a second Core Animation upscale on top of it
//! (the softness a `drawableSize` pinned to source resolution produces on any window bigger than
//! the stream).

use std::ptr::NonNull;
use std::sync::Arc;

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2_core_foundation::{CFRetained, CGSize};
use objc2_core_video::{
    CVMetalTexture, CVMetalTextureCache, CVMetalTextureGetTexture, CVPixelBuffer,
};
use objc2_foundation::NSString;
use objc2_metal::{
    MTLClearColor, MTLCommandBuffer, MTLCommandEncoder, MTLCommandQueue, MTLDevice, MTLDrawable,
    MTLFunction, MTLLibrary, MTLLoadAction, MTLPixelFormat, MTLPrimitiveType, MTLRegion,
    MTLRenderCommandEncoder, MTLRenderPassDescriptor, MTLRenderPipelineDescriptor,
    MTLRenderPipelineState, MTLSamplerAddressMode, MTLSamplerDescriptor, MTLSamplerMinMagFilter,
    MTLSamplerState, MTLStorageMode, MTLStoreAction, MTLTexture, MTLTextureDescriptor,
    MTLTextureUsage,
};
use objc2_quartz_core::{CAMetalDrawable, CAMetalLayer};

use crate::media::MediaError;

use super::present::{
    plane_repack_passes, ColorMatrix, ColorRange, CvPixelBufferFrame, FrameColorimetry,
    FramePixels, FrameSurface, MetalSink, PresentFrame, PresentOutcome, PresentedObserver,
    PresentedSample, SurfaceMismatch,
};

/// YUV→RGB coefficients in the `[0,255]` sample domain, plus the two scalars that map a normalized
/// texture sample into that domain.
///
/// One struct is the single source of truth for the CPU reference convert and the GPU shader: the
/// shader reads it as a uniform, so the two paths cannot diverge (a unit test asserts the BT.709
/// limited-range instance still matches the values the verified-correct CPU convert shipped with).
#[derive(Debug, Clone, Copy, PartialEq)]
#[repr(C)]
pub struct ColorParams {
    /// Luma black-level bias subtracted before scaling (16 for limited range, 0 for full).
    pub y_bias: f32,
    /// Luma expansion scale (`255/219` for limited range, `1.0` for full).
    pub y_scale: f32,
    /// V→R coefficient.
    pub v_to_r: f32,
    /// U→G coefficient (negative).
    pub u_to_g: f32,
    /// V→G coefficient (negative).
    pub v_to_g: f32,
    /// U→B coefficient.
    pub u_to_b: f32,
    /// Multiplier taking a normalized `[0,1]` texture sample into the `[0,255]` domain: `255` for
    /// 8-bit textures, `65535/256` for P010's 10-bits-in-the-high-bits 16-bit storage.
    pub sample_scale: f32,
    /// Neutral chroma value in the `[0,255]` domain (always 128).
    pub chroma_center: f32,
}

/// The BT.709 limited-range 8-bit constants the original verified-correct CPU convert shipped
/// with (visual-inspection 2026-06-20 §2.4).
///
/// Production derives every matrix generically in [`ColorParams::for_frame`]; this exists so the
/// tests can pin that derivation to the values that were actually seen on screen.
#[cfg(test)]
fn bt709_limited_8bit() -> ColorParams {
    ColorParams {
        y_bias: 16.0,
        y_scale: 1.164_383,
        v_to_r: 1.792_741,
        u_to_g: -0.213_249,
        v_to_g: -0.532_909,
        u_to_b: 2.112_402,
        sample_scale: 255.0,
        chroma_center: 128.0,
    }
}

impl ColorParams {
    /// Derive the conversion for one frame's colorimetry.
    ///
    /// Coefficients come from the matrix's luma weights (`Kr`, `Kb`) by the standard
    /// non-constant-luminance derivation, then limited range applies the `255/219` luma and
    /// `255/224` chroma expansions. That is exactly how the BT.709 constants above were produced,
    /// so BT.601 and BT.2020 arrive by the same route instead of by a second hard-coded table.
    pub fn for_frame(colorimetry: &FrameColorimetry) -> Self {
        let (kr, kb) = match colorimetry.matrix {
            ColorMatrix::Bt601 => (0.299_f32, 0.114_f32),
            ColorMatrix::Smpte240m => (0.212_f32, 0.087_f32),
            ColorMatrix::Bt709 => (0.212_6_f32, 0.072_2_f32),
            ColorMatrix::Bt2020 => (0.262_7_f32, 0.059_3_f32),
        };
        let kg = 1.0 - kr - kb;
        let (y_bias, y_scale, chroma_scale) = match colorimetry.range {
            // Limited ("video"/studio) range: Y in [16,235], chroma in [16,240] at 8 bits.
            ColorRange::Limited => (16.0, 255.0 / 219.0, 255.0 / 224.0),
            ColorRange::Full => (0.0, 1.0, 1.0),
        };
        ColorParams {
            y_bias,
            y_scale,
            v_to_r: 2.0 * (1.0 - kr) * chroma_scale,
            u_to_g: -2.0 * (1.0 - kb) * kb / kg * chroma_scale,
            v_to_g: -2.0 * (1.0 - kr) * kr / kg * chroma_scale,
            u_to_b: 2.0 * (1.0 - kb) * chroma_scale,
            sample_scale: sample_scale_for(colorimetry.bit_depth),
            chroma_center: 128.0,
        }
    }
}

/// Multiplier from a normalized texture sample to the `[0,255]` coefficient domain.
///
/// 8-bit planes live in `R8Unorm`/`RG8Unorm`, so a sample is `code/255`. P010 stores its 10 bits
/// **left-aligned** in 16 bits (`code10 << 6`), so a `R16Unorm` sample is `(code10 << 6)/65535`;
/// dividing by 4 to reach the 8-bit domain gives `sample * 65535/256`.
fn sample_scale_for(bit_depth: u8) -> f32 {
    if bit_depth > 8 {
        65_535.0 / 256.0
    } else {
        255.0
    }
}

/// What the IOSurface itself says about a frame's samples.
///
/// The Core Video format code fixes the sample width *and* the code range, and it describes the
/// memory the GPU is about to sample — so it, not the caps, decides the texture formats and the
/// conversion constants. Deriving those from caps instead means a decoder that negotiates one thing
/// and hands back another renders wrong with nothing to show for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct SurfaceLayout {
    /// Texture format for the luma plane.
    luma_format: MTLPixelFormat,
    /// Texture format for the interleaved chroma plane.
    chroma_format: MTLPixelFormat,
    /// Bits per component actually carried by the samples.
    bit_depth: u8,
    /// Code range the samples occupy.
    range: ColorRange,
}

/// Decode a Core Video bi-planar 4:2:0 format code into the layout the render path needs.
///
/// Only the four bi-planar 4:2:0 codes VideoToolbox produces for H.264/HEVC are accepted; anything
/// else would need a different shader and different plane bindings, so it is an error rather than a
/// guess. The 10-bit codes store their samples left-aligned in 16 bits, which is what
/// [`sample_scale_for`] compensates for.
fn surface_layout(pixel_format: u32) -> Option<SurfaceLayout> {
    let eight_bit = (MTLPixelFormat::R8Unorm, MTLPixelFormat::RG8Unorm);
    let ten_bit = (MTLPixelFormat::R16Unorm, MTLPixelFormat::RG16Unorm);
    let (formats, bit_depth, range) = match &pixel_format.to_be_bytes() {
        // kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange
        b"420v" => (eight_bit, 8, ColorRange::Limited),
        // kCVPixelFormatType_420YpCbCr8BiPlanarFullRange
        b"420f" => (eight_bit, 8, ColorRange::Full),
        // kCVPixelFormatType_420YpCbCr10BiPlanarVideoRange
        b"x420" => (ten_bit, 10, ColorRange::Limited),
        // kCVPixelFormatType_420YpCbCr10BiPlanarFullRange
        b"xf20" => (ten_bit, 10, ColorRange::Full),
        _ => return None,
    };
    Some(SurfaceLayout {
        luma_format: formats.0,
        chroma_format: formats.1,
        bit_depth,
        range,
    })
}

/// Render a Core Video format code as its four-character code, for error messages.
fn fourcc(code: u32) -> String {
    String::from_utf8_lossy(&code.to_be_bytes()).into_owned()
}

/// Which plane layout the currently-allocated *software* plane textures hold, so they are only
/// reallocated on a real format/resolution change.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PlaneKind {
    /// Three planar textures: Y (`R8`), U (`R8`), V (`R8`).
    I420,
    /// Two textures: Y (`R8`) + interleaved UV (`RG8`).
    Nv12,
}

/// The presentation surface's backing pixel size — `bounds × contentsScale`, rounded to the
/// nearest pixel and floored at `1` so a transient zero-bounds layer (before the shell's first
/// layout pass) never hands Metal a `0x0` `drawableSize`: that is the single biggest silent cause
/// of a black surface (`nextDrawable()` returns `nil` forever once it does — see the
/// `nextDrawable` diagnostic in `encode`/`upload_cpu`).
///
/// This — never a decoded frame's resolution — is what `drawableSize` must track; see the module's
/// "Drawable sizing" docs. Pure and unit-tested directly (no `CALayer` needed) because it is the
/// one calculation the whole fix hinges on.
fn backing_pixel_size(bounds_width: f64, bounds_height: f64, contents_scale: f64) -> (u32, u32) {
    let px = |dim: f64| -> u32 {
        let rounded = (dim * contents_scale).round();
        if rounded.is_finite() && rounded >= 1.0 {
            rounded as u32
        } else {
            1
        }
    };
    (px(bounds_width), px(bounds_height))
}

/// Clip-space scale applied to the fit-quad vertices so a decoded frame is drawn
/// aspect-correct (letterboxed or pillarboxed) inside a drawable whose aspect ratio may differ —
/// the shader-side replacement for letting Core Animation image-scale the drawable's contents
/// (see the module's "Drawable sizing" docs). `#[repr(C)]`, two `f32`s: exactly the `float2` both
/// `v_fullscreen` entry points declare as a vertex-stage uniform.
#[derive(Debug, Clone, Copy, PartialEq)]
#[repr(C)]
struct FitScale {
    x: f32,
    y: f32,
}

impl FitScale {
    /// `frame` is the decoded stream's pixel dimensions; `drawable` is the presentation surface's
    /// current backing pixel size (from [`backing_pixel_size`] — never the other way around). One
    /// axis is always `1.0` (the frame touches that edge of the drawable); the other is `<= 1.0`
    /// and centers the letterbox/pillarbox bars, matching `contentsGravity = .resizeAspect`'s
    /// "contain" fit.
    ///
    /// A degenerate (zero) input maps to `(1.0, 1.0)` rather than dividing by zero. Callers already
    /// skip presenting a frame with a zero dimension ([`CaMetalLayerSink::upload`]), and
    /// `backing_pixel_size` never returns zero, so this is a defensive default, not a real path.
    fn for_frame(frame_w: u32, frame_h: u32, drawable_w: u32, drawable_h: u32) -> FitScale {
        if frame_w == 0 || frame_h == 0 || drawable_w == 0 || drawable_h == 0 {
            return FitScale { x: 1.0, y: 1.0 };
        }
        let frame_aspect = frame_w as f64 / frame_h as f64;
        let drawable_aspect = drawable_w as f64 / drawable_h as f64;
        if frame_aspect >= drawable_aspect {
            FitScale {
                x: 1.0,
                y: (drawable_aspect / frame_aspect) as f32,
            }
        } else {
            FitScale {
                x: (frame_aspect / drawable_aspect) as f32,
                y: 1.0,
            }
        }
    }
}

/// A [`MetalSink`] that presents decoded frames into a Swift-owned `CAMetalLayer`.
pub struct CaMetalLayerSink {
    /// The Swift-owned layer we render into (retained for our lifetime).
    layer: Retained<CAMetalLayer>,
    /// The Metal device backing the layer.
    device: Retained<ProtocolObject<dyn MTLDevice>>,
    /// The command queue we submit present command buffers on.
    queue: Retained<ProtocolObject<dyn MTLCommandQueue>>,
    /// GPU YUV→RGB converter. `None` **only** when the operator explicitly asked for the CPU
    /// reference convert with `QUASAR_GPU_CONVERT=off`; a build failure is an error, not a fallback.
    gpu: Option<GpuConverter>,
    /// Texture cache binding `MTLTexture`s over VideoToolbox IOSurfaces (the zero-copy path).
    /// Built lazily on the first native frame and rebuilt on a surface generation change.
    cv_cache: Option<CvTextureCache>,
    /// Reusable RGBA scratch buffer (CPU convert only), grown on demand to avoid per-frame alloc.
    rgba: Vec<u8>,
    /// Cached `shared`-storage staging texture (CPU convert only), reallocated on a frame-size
    /// change. Sized to the *frame*, not the drawable — see `render_cpu_frame`.
    staging: Option<Retained<ProtocolObject<dyn MTLTexture>>>,
    /// Last frame size the CPU staging texture was allocated for.
    sized: Option<(u32, u32)>,
    /// Lazily-built passthrough renderer (samples the CPU staging texture through the same
    /// aspect-fit vertex shader the GPU paths use). Built on first use because it is needed only
    /// on the explicit `QUASAR_GPU_CONVERT=off` path.
    passthrough: Option<PassthroughRenderer>,
    /// The presentation surface's current backing pixel size (`bounds × contentsScale`), as last
    /// pushed to `drawableSize`. See the module's "Drawable sizing" docs — this, never a decoded
    /// frame's dimensions, is what `drawableSize` tracks.
    backing_px: (u32, u32),
    /// On-screen presentation observer, installed by the engine's present worker.
    observer: Option<Arc<dyn PresentedObserver>>,
    /// Drawables acquired via `nextDrawable()` on the CPU-convert path (`upload_cpu`), for the
    /// `photon-present:` diagnostic. The GPU path's own counters live on [`GpuConverter`].
    drawables_acquired: u64,
    /// Times `nextDrawable()` returned `nil` on the CPU-convert path.
    drawable_acquire_timeouts: u64,
    /// Whether the one-time `photon-present: first frame` diagnostic has fired yet. Logged once,
    /// at the first successful `upload()` of any kind, with the decoded frame's own pixel
    /// format/colour range/bit depth/transfer characteristic next to the layer's pixel
    /// format/drawableSize/contentsScale — the two ends of the pipeline whose disagreement is
    /// exactly what a silent black-but-decoding session would come from (a decoded surface this
    /// sink is not actually reading correctly, or a transfer characteristic — PQ/HLG — the
    /// fragment shader has no inverse-EOTF for and renders as if it were plain gamma).
    first_present_logged: bool,
}

// SAFETY: `Retained` objc objects are not `Send` by default because most UIKit/AppKit objects are
// main-thread-only. `CAMetalLayer`, `MTLDevice`, `MTLCommandQueue`, the Metal pipeline/texture
// objects and `CVMetalTextureCache` are all documented as usable from a background thread (Metal
// command submission is explicitly thread-safe, and a `CAMetalLayer`'s `nextDrawable`/property
// access is safe off-main as long as a single thread owns it at a time). The sink is owned by
// exactly one present worker thread, which guarantees that single ownership.
unsafe impl Send for CaMetalLayerSink {}

impl CaMetalLayerSink {
    /// Build a sink from a raw `CAMetalLayer*` (an opaque pointer the Swift shell produced with
    /// `Unmanaged.passUnretained(layer).toOpaque()`).
    ///
    /// # Safety
    /// `ptr` must be a valid, non-null pointer to a live `CAMetalLayer` that outlives this sink
    /// (the shell keeps the layer alive for the session). Passing anything else is undefined
    /// behavior. The FFI wrapper ([`crate::ffi_media`]) is the only caller and documents the
    /// contract to the Swift side.
    pub unsafe fn from_layer_ptr(ptr: u64) -> Result<Self, MediaError> {
        let raw = ptr as *mut CAMetalLayer;
        let nn = NonNull::new(raw)
            .ok_or_else(|| MediaError::Present("null CAMetalLayer pointer".into()))?;
        // Retain the caller's layer: we hold a +1 reference for our lifetime so it cannot be freed
        // out from under the render thread.
        let layer: Retained<CAMetalLayer> = unsafe { Retained::retain(nn.as_ptr()) }
            .ok_or_else(|| MediaError::Present("failed to retain CAMetalLayer".into()))?;

        // Pick the device the system would use for this display.
        let device = objc2_metal::MTLCreateSystemDefaultDevice().ok_or_else(|| {
            MediaError::Present("no Metal device (MTLCreateSystemDefaultDevice)".into())
        })?;
        let queue = device
            .newCommandQueue()
            .ok_or_else(|| MediaError::Present("failed to create MTLCommandQueue".into()))?;

        // Decide the convert path. GPU is the default. `QUASAR_GPU_CONVERT=off` is the only way to
        // reach the CPU reference convert: a GPU pipeline that fails to build is a hard error, so a
        // run can never silently report zero-copy numbers measured on a CPU path (MED-09).
        let gpu = if env_disables_gpu() {
            crate::log_line!(
                "media_shared: QUASAR_GPU_CONVERT=off — CPU reference convert, zero-copy disabled"
            );
            None
        } else {
            Some(GpuConverter::new(&device)?)
        };

        // Bind the layer to our device and configure it for BGRA8 present. The CPU convert uploads
        // into a staging texture and blits onto the drawable, which requires the drawable to be
        // writable (not framebuffer-only); the GPU paths render into the drawable as a render
        // target, for which the default `framebufferOnly = true` is both sufficient and optimal.
        layer.setDevice(Some(&device));
        layer.setPixelFormat(MTLPixelFormat::BGRA8Unorm);
        layer.setFramebufferOnly(gpu.is_some());

        let mut sink = CaMetalLayerSink {
            layer,
            device,
            queue,
            gpu,
            cv_cache: None,
            rgba: Vec::new(),
            staging: None,
            sized: None,
            passthrough: None,
            backing_px: (0, 0),
            observer: None,
            drawables_acquired: 0,
            drawable_acquire_timeouts: 0,
            first_present_logged: false,
        };
        sink.sync_backing_size();
        Ok(sink)
    }

    /// Set `drawableSize` from the layer's own `bounds × contentsScale` — the shell's real backing
    /// pixel size — never from a decoded frame (see the module's "Drawable sizing" docs). Called at
    /// bind and on every [`MetalSink::reconfigure_surface`]; a no-op once the layer already carries
    /// the size computed here.
    fn sync_backing_size(&mut self) {
        let bounds = self.layer.bounds();
        let size = backing_pixel_size(
            bounds.size.width,
            bounds.size.height,
            self.layer.contentsScale(),
        );
        if self.backing_px == size {
            return;
        }
        self.layer.setDrawableSize(CGSize {
            width: size.0 as f64,
            height: size.1 as f64,
        });
        self.backing_px = size;
    }

    /// Render a native IOSurface-backed `CVPixelBuffer` with no CPU pass over the pixels.
    fn upload_native(
        &mut self,
        frame: &CvPixelBufferFrame,
        colorimetry: &FrameColorimetry,
        capture_ntp64: Option<u64>,
    ) -> Result<PresentOutcome, MediaError> {
        let gpu = self.gpu.as_mut().ok_or_else(|| {
            MediaError::Present(
                "native CVPixelBuffer present requires the GPU convert path (QUASAR_GPU_CONVERT=off)"
                    .into(),
            )
        })?;
        if self.cv_cache.is_none() {
            self.cv_cache = Some(CvTextureCache::new(&self.device)?);
        }
        let cache = self
            .cv_cache
            .as_ref()
            .ok_or_else(|| MediaError::Present("CVMetalTextureCache unavailable".into()))?;

        let (w, h) = frame.dims();

        // The IOSurface is ground truth for the sample layout: it is the memory the GPU samples,
        // and its format code fixes both the sample width and the code range. Caps only *describe*
        // it, so where the two disagree the surface wins and the disagreement is reported.
        let layout = surface_layout(frame.pixel_format()).ok_or_else(|| {
            MediaError::Present(format!(
                "unsupported CVPixelBuffer format '{}'; the zero-copy path binds bi-planar 4:2:0 \
                 only ('420v', '420f', 'x420', 'xf20')",
                fourcc(frame.pixel_format())
            ))
        })?;
        let mismatch = if layout.bit_depth != colorimetry.bit_depth {
            Some(SurfaceMismatch::BitDepth {
                surface: layout.bit_depth,
                caps: colorimetry.bit_depth,
            })
        } else if layout.range != colorimetry.range {
            Some(SurfaceMismatch::Range {
                surface: layout.range,
                caps: colorimetry.range,
            })
        } else {
            None
        };
        let corrected_colorimetry = FrameColorimetry {
            // Matrix and transfer are genuinely caps-only — no Core Video format code carries
            // them. Range and bit depth come from the surface.
            range: layout.range,
            bit_depth: layout.bit_depth,
            ..*colorimetry
        };
        let params = ColorParams::for_frame(&corrected_colorimetry);
        log_first_present_once(
            &mut self.first_present_logged,
            &self.layer,
            "native/zero-copy",
            &corrected_colorimetry,
            w,
            h,
        );

        let pixel_buffer = frame.buffer();
        let luma =
            cache.plane_texture(pixel_buffer, layout.luma_format, w as usize, h as usize, 0)?;
        let chroma = cache.plane_texture(
            pixel_buffer,
            layout.chroma_format,
            w.div_ceil(2) as usize,
            h.div_ceil(2) as usize,
            1,
        )?;

        let fit = FitScale::for_frame(w, h, self.backing_px.0, self.backing_px.1);
        let textures = BoundPlanes {
            y: luma.texture,
            chroma: Some(chroma.texture),
            u: None,
            v: None,
        };
        // Keep the `CVMetalTexture` handles alive until the GPU is finished with them: Core Video
        // recycles the underlying binding as soon as the last reference drops.
        let hold = vec![luma.handle, chroma.handle];
        gpu.encode(
            &self.queue,
            &self.layer,
            &textures,
            &params,
            fit,
            /* triplanar */ false,
            self.observer.clone(),
            capture_ntp64,
            hold,
            Some(cache.handle()),
        )?;
        Ok(PresentOutcome {
            mismatch,
            ..PresentOutcome::ZERO_COPY
        })
    }

    /// CPU-convert fallback: YUV→BGRA on the CPU into a frame-sized staging texture, then a
    /// fullscreen-quad render pass samples it into the drawable, aspect-fit via [`FitScale`]
    /// the same way the GPU paths are — a same-size blit stopped being possible once `drawableSize`
    /// was decoupled from the frame's own dimensions (see the module's "Drawable sizing" docs). The
    /// verified-correct reference path, reached only by explicit operator request.
    fn upload_cpu(
        &mut self,
        pixels: &FramePixels,
        colorimetry: &FrameColorimetry,
        capture_ntp64: Option<u64>,
        w: u32,
        h: u32,
    ) -> Result<PresentOutcome, MediaError> {
        self.ensure_cpu_staging(w, h)?;

        // CPU YUV→BGRA into the reusable scratch buffer (BGRA byte order to match BGRA8Unorm).
        let needed = (w as usize) * (h as usize) * 4;
        if self.rgba.len() != needed {
            self.rgba.resize(needed, 0);
        }
        let params = ColorParams::for_frame(colorimetry);
        log_first_present_once(
            &mut self.first_present_logged,
            &self.layer,
            "cpu-convert",
            colorimetry,
            w,
            h,
        );
        convert_to_bgra(pixels, &params, &mut self.rgba);

        // Upload the packed BGRA into the CPU-writable staging texture.
        let staging = self
            .staging
            .as_ref()
            .ok_or_else(|| MediaError::Present("staging texture not allocated".into()))?;
        let region = region_2d(w, h);
        let bytes_per_row = (w as usize) * 4;
        // SAFETY: `region` matches the staging texture's dimensions, the source slice is exactly
        // `bytes_per_row * h` bytes, and the texture is BGRA8 (4 bytes/px).
        unsafe {
            staging.replaceRegion_mipmapLevel_withBytes_bytesPerRow(
                region,
                0,
                NonNull::new_unchecked(self.rgba.as_ptr() as *mut std::ffi::c_void),
                bytes_per_row,
            );
        }

        if self.passthrough.is_none() {
            self.passthrough = Some(PassthroughRenderer::new(&self.device)?);
        }
        let renderer = self
            .passthrough
            .as_ref()
            .ok_or_else(|| MediaError::Present("passthrough renderer vanished".into()))?;
        let fit = FitScale::for_frame(w, h, self.backing_px.0, self.backing_px.1);

        // Acquire the command buffer *before* the drawable: the `CAMetalLayer` drawable pool is
        // finite (default 3), and a drawable is only returned to the pool once it is presented. If
        // we grabbed the drawable first and then `commandBuffer()` failed, that drawable would
        // leak — three such failures exhaust the pool and `nextDrawable()` then blocks ~1s and
        // returns nil forever, i.e. a permanent freeze (visual-inspection Bug 1). Ordering the
        // command buffer first means an error here strands nothing.
        let cmd = self
            .queue
            .commandBuffer()
            .ok_or_else(|| MediaError::Present("no command buffer".into()))?;
        let drawable = match self.layer.nextDrawable() {
            Some(drawable) => {
                self.drawables_acquired += 1;
                drawable
            }
            None => {
                self.drawable_acquire_timeouts += 1;
                crate::log_line!(
                    "photon-present: CAMetalLayer.nextDrawable() returned nil (drawableSize={:?}, \
                     pixelFormat={:?}); frame dropped, pool likely exhausted or drawable is 0x0",
                    self.layer.drawableSize(),
                    self.layer.pixelFormat()
                );
                return Err(MediaError::Present(
                    "CAMetalLayer returned no drawable".into(),
                ));
            }
        };

        // Once the drawable is acquired we MUST present it on every path, even on error, so the
        // pool recycles it. A failed render encoder presents the (uncleared) drawable rather than
        // returning early and leaking it — one stale frame on a should-never-happen path beats a
        // permanent stall.
        let pass = MTLRenderPassDescriptor::new();
        // SAFETY: attachment 0 is always valid on a fresh render pass descriptor.
        let color0 = unsafe { pass.colorAttachments().objectAtIndexedSubscript(0) };
        color0.setTexture(Some(&drawable.texture()));
        color0.setLoadAction(MTLLoadAction::Clear);
        color0.setStoreAction(MTLStoreAction::Store);
        color0.setClearColor(MTLClearColor {
            red: 0.0,
            green: 0.0,
            blue: 0.0,
            alpha: 1.0,
        });
        match cmd.renderCommandEncoderWithDescriptor(&pass) {
            Some(enc) => {
                enc.setRenderPipelineState(&renderer.pipeline);
                // SAFETY: texture/sampler/buffer indices match `PASSTHROUGH_SHADER_SOURCE`'s
                // `[[texture(0)]]`, `[[sampler(0)]]` and vertex `[[buffer(0)]]` bindings; `fit` is
                // a `#[repr(C)]` pair of `f32`s, exactly the `float2` the shader declares.
                unsafe {
                    enc.setFragmentTexture_atIndex(Some(staging), 0);
                    enc.setFragmentSamplerState_atIndex(Some(&renderer.sampler), 0);
                    enc.setVertexBytes_length_atIndex(
                        NonNull::from(&fit).cast::<std::ffi::c_void>(),
                        std::mem::size_of::<FitScale>(),
                        0,
                    );
                    draw_fit_quad(&enc);
                }
                enc.endEncoding();
            }
            None => {
                crate::log_line!(
                    "media_shared: no render encoder; presenting drawable uncleared to avoid pool \
                     leak"
                );
            }
        }

        present_and_commit(&cmd, &drawable, self.observer.clone(), capture_ntp64);
        // One repack pass per plane to produce `FramePixels`, then a whole-frame BGRA convert and a
        // whole-frame staging upload.
        Ok(PresentOutcome::with_copies(
            plane_repack_passes(&PresentFrame {
                surface: FrameSurface::Pixels(pixels.clone()),
                colorimetry: *colorimetry,
                timings: Default::default(),
            }) + 2,
        ))
    }

    /// Ensure the CPU-writable staging texture matches the frame's own dimensions (CPU convert
    /// only). Only reallocates on a real resolution change. Never touches `drawableSize` — that
    /// tracks the presentation surface, not the frame; see `sync_backing_size`.
    fn ensure_cpu_staging(&mut self, w: u32, h: u32) -> Result<(), MediaError> {
        if self.sized == Some((w, h)) {
            return Ok(());
        }

        // (Re)build the CPU-writable staging texture at the new size.
        // SAFETY: a standard 2D BGRA8 descriptor with valid dimensions.
        let desc = unsafe {
            MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(
                MTLPixelFormat::BGRA8Unorm,
                w as usize,
                h as usize,
                false,
            )
        };
        desc.setStorageMode(MTLStorageMode::Shared);
        desc.setUsage(MTLTextureUsage::ShaderRead);
        let tex = self
            .device
            .newTextureWithDescriptor(&desc)
            .ok_or_else(|| MediaError::Present("failed to create staging MTLTexture".into()))?;
        self.staging = Some(tex);
        self.sized = Some((w, h));
        Ok(())
    }
}

impl MetalSink for CaMetalLayerSink {
    fn upload(&mut self, frame: &PresentFrame) -> Result<PresentOutcome, MediaError> {
        let (w, h) = frame.dims();
        if w == 0 || h == 0 {
            // Nothing was submitted. Reporting this as zero-copy would let a session that
            // presented no pixels at all show a clean zero-copy run.
            return Ok(PresentOutcome::SKIPPED);
        }
        let capture_ntp64 = frame.timings.capture_ntp64;
        match &frame.surface {
            FrameSurface::CvPixelBuffer(native) => {
                self.upload_native(native, &frame.colorimetry, capture_ntp64)
            }
            FrameSurface::Pixels(pixels) => {
                if self.gpu.is_some() {
                    let params = ColorParams::for_frame(&frame.colorimetry);
                    let fit = FitScale::for_frame(w, h, self.backing_px.0, self.backing_px.1);
                    let observer = self.observer.clone();
                    // Disjoint field borrows: `gpu` (mut) vs. `device`/`queue`/`layer` (shared).
                    let gpu = self
                        .gpu
                        .as_mut()
                        .ok_or_else(|| MediaError::Present("GPU converter vanished".into()))?;
                    log_first_present_once(
                        &mut self.first_present_logged,
                        &self.layer,
                        "gpu-planes",
                        &frame.colorimetry,
                        w,
                        h,
                    );
                    gpu.render_planes(
                        &self.device,
                        &self.queue,
                        &self.layer,
                        pixels,
                        &params,
                        fit,
                        observer,
                        capture_ntp64,
                        w,
                        h,
                    )?;
                    // Two full-frame passes per plane: the stride→tight repack that produced
                    // `FramePixels`, and the `replaceRegion` upload into the plane texture.
                    Ok(PresentOutcome::with_copies(2 * plane_repack_passes(frame)))
                } else {
                    self.upload_cpu(pixels, &frame.colorimetry, capture_ntp64, w, h)
                }
            }
        }
    }

    fn set_presented_observer(&mut self, observer: Arc<dyn PresentedObserver>) {
        self.observer = Some(observer);
    }

    /// With the CPU reference convert selected there is no GPU path to bind an IOSurface to, so
    /// the engine must produce [`FramePixels`] instead of handing over a surface this sink would
    /// only be able to present by mapping.
    fn accepts_native_surface(&self) -> bool {
        self.gpu.is_some()
    }

    fn reports_scanout(&self) -> bool {
        // Simulator CAMetalDrawable does not implement addPresentedHandler:. Its
        // first-frame milestone must use submission, never invented scanout timing.
        !cfg!(target_env = "sim")
    }

    fn reconfigure_surface(&mut self, width_px: u32, height_px: u32) {
        // A generation bump means the shell rebound (or rescaled) its layer. Resync `drawableSize`
        // from the layer's own `bounds × contentsScale` — the caller's `width_px`/`height_px` are
        // logged as the shell's own account of the same number, not trusted over the layer itself
        // (see `sync_backing_size` / the module's "Drawable sizing" docs). The texture cache is
        // tied to the device/surface pairing, so drop it: the next native frame rebuilds it.
        // Plane textures and the staging texture are keyed by their own layout and reallocate on
        // demand, so clearing the cached layout is enough to force a fresh configure.
        self.sync_backing_size();
        self.cv_cache = None;
        self.sized = None;
        if let Some(gpu) = self.gpu.as_mut() {
            gpu.layout = None;
        }
        crate::log_line!(
            "media_shared: presentation surface reconfigured to {width_px}x{height_px} backing \
             pixels (drawableSize now {:?})",
            self.backing_px
        );
    }

    fn surface_diagnostics(&self) -> super::present::SurfaceDiagnostics {
        let size = self.layer.drawableSize();
        let acquired =
            self.drawables_acquired + self.gpu.as_ref().map_or(0, |gpu| gpu.drawables_acquired);
        let timeouts = self.drawable_acquire_timeouts
            + self
                .gpu
                .as_ref()
                .map_or(0, |gpu| gpu.drawable_acquire_timeouts);
        super::present::SurfaceDiagnostics {
            attached: true,
            drawable_size: (size.width.max(0.0) as u32, size.height.max(0.0) as u32),
            pixel_format: pixel_format_label(self.layer.pixelFormat()),
            contents_scale: self.layer.contentsScale(),
            drawables_acquired: acquired,
            // `present_and_commit` runs unconditionally on every acquired drawable (even a failed
            // blit still presents it uncopied, see `upload_cpu`), so "presented" and "acquired"
            // are the same count on this sink today; kept as a distinct field because that
            // invariant belongs to this implementation, not to the diagnostic's contract.
            drawables_presented: acquired,
            drawable_acquire_timeouts: timeouts,
        }
    }
}

/// A short human-readable label for the small set of `MTLPixelFormat`s this sink actually uses,
/// for the `photon-present:` diagnostic. Not exhaustive by design — this sink only ever sets
/// `BGRA8Unorm` today, so anything else means something upstream (or a future change here)
/// mis-set the layer's format, and that is exactly the case this label exists to make visible.
fn pixel_format_label(format: MTLPixelFormat) -> &'static str {
    match format {
        MTLPixelFormat::BGRA8Unorm => "bgra8unorm",
        _ => "other (expected bgra8unorm)",
    }
}

/// Log the one-time `photon-present: first frame` diagnostic (see `CaMetalLayerSink`'s
/// `first_present_logged` field doc), if it has not fired yet this sink's lifetime.
///
/// A free function taking the specific fields it needs, rather than a `&mut self` method: at
/// every call site this runs while other parts of `CaMetalLayerSink` (`gpu`/`cv_cache`/`staging`)
/// are already borrowed for the frame's own upload, and a method call would have to borrow all of
/// `self` to reach `logged`/`layer`.
fn log_first_present_once(
    logged: &mut bool,
    layer: &CAMetalLayer,
    path: &str,
    colorimetry: &FrameColorimetry,
    w: u32,
    h: u32,
) {
    if *logged {
        return;
    }
    *logged = true;
    let drawable = layer.drawableSize();
    crate::log_line!(
        "photon-present: first frame path={path} frame[{w}x{h} matrix={:?} range={:?} \
         bit_depth={} transfer={:?} is_hdr={}] layer[drawable={}x{} format={} scale={:.2}]",
        colorimetry.matrix,
        colorimetry.range,
        colorimetry.bit_depth,
        colorimetry.transfer,
        colorimetry.is_hdr(),
        drawable.width as u32,
        drawable.height as u32,
        pixel_format_label(layer.pixelFormat()),
        layer.contentsScale(),
    );
}

/// Whether `QUASAR_GPU_CONVERT` requests the CPU path. `off`/`0`/`false`/`no` disable the GPU path.
fn env_disables_gpu() -> bool {
    match std::env::var("QUASAR_GPU_CONVERT") {
        Ok(v) => matches!(
            v.trim().to_ascii_lowercase().as_str(),
            "off" | "0" | "false" | "no"
        ),
        Err(_) => false,
    }
}

/// A `MTLRegion` covering a whole 2D texture.
fn region_2d(w: u32, h: u32) -> MTLRegion {
    MTLRegion {
        origin: objc2_metal::MTLOrigin { x: 0, y: 0, z: 0 },
        size: objc2_metal::MTLSize {
            width: w as usize,
            height: h as usize,
            depth: 1,
        },
    }
}

/// Present `drawable` on `cmd`, attach the scanout-timing handler, and commit.
///
/// Shared by every convert path so the drawable is always released back to the finite pool and
/// every presented frame reports its real `presentedTime` (MED-14).
fn present_and_commit(
    cmd: &ProtocolObject<dyn MTLCommandBuffer>,
    drawable: &ProtocolObject<dyn CAMetalDrawable>,
    observer: Option<Arc<dyn PresentedObserver>>,
    capture_ntp64: Option<u64>,
) {
    let drawable_obj: &ProtocolObject<dyn MTLDrawable> = ProtocolObject::from_ref(drawable);
    if let Some(observer) = observer.filter(|_| !cfg!(target_env = "sim")) {
        // Core Animation calls this once the drawable has actually been scanned out (or been
        // skipped, in which case `presentedTime` is 0). Reference-counted handles released inside
        // an Objective-C block on a Core Animation thread are fine: both `Retained` and
        // `CFRetained` release atomically.
        let handler = RcBlock::new(move |presented: NonNull<ProtocolObject<dyn MTLDrawable>>| {
            // SAFETY: Core Animation passes the drawable that was just presented; it is live for
            // the duration of the callback.
            let presented_time_s = unsafe { presented.as_ref() }.presentedTime();
            observer.on_presented(PresentedSample {
                presented_time_s,
                capture_ntp64,
            });
        });
        // SAFETY: `handler` is a live block for the duration of this call; Metal copies it.
        unsafe { drawable_obj.addPresentedHandler(RcBlock::as_ptr(&handler)) };
    }
    cmd.presentDrawable(drawable_obj);
    cmd.commit();
}

/// A `CVMetalTextureCache` plus the plane binding it produces.
///
/// The cache is what makes the present zero-copy: it hands back an `MTLTexture` that *aliases* the
/// `CVPixelBuffer`'s IOSurface instead of allocating and filling a new one.
struct CvTextureCache {
    cache: CFRetained<CVMetalTextureCache>,
}

/// One plane bound as a Metal texture. `handle` must outlive the GPU work that samples `texture`.
struct BoundPlane {
    handle: CFRetained<CVMetalTexture>,
    texture: Retained<ProtocolObject<dyn MTLTexture>>,
}

impl CvTextureCache {
    /// A retained handle to the cache, for the completion handler that flushes it.
    fn handle(&self) -> CFRetained<CVMetalTextureCache> {
        self.cache.clone()
    }

    fn new(device: &ProtocolObject<dyn MTLDevice>) -> Result<Self, MediaError> {
        let mut out: *mut CVMetalTextureCache = std::ptr::null_mut();
        // SAFETY: `out` is a valid pointer to a null-initialised slot; no attribute dictionaries
        // are passed, so there are no generics to get wrong.
        let status = unsafe {
            CVMetalTextureCache::create(None, None, device, None, NonNull::from(&mut out))
        };
        if status != 0 {
            return Err(MediaError::Present(format!(
                "CVMetalTextureCacheCreate failed ({status})"
            )));
        }
        let cache = NonNull::new(out)
            .ok_or_else(|| MediaError::Present("CVMetalTextureCacheCreate returned null".into()))?;
        // SAFETY: `create` returns a +1 reference we now own.
        let cache = unsafe { CFRetained::from_raw(cache) };
        Ok(CvTextureCache { cache })
    }

    /// Bind one plane of `pixel_buffer` as an `MTLTexture` over its IOSurface.
    fn plane_texture(
        &self,
        pixel_buffer: &CVPixelBuffer,
        format: MTLPixelFormat,
        width: usize,
        height: usize,
        plane: usize,
    ) -> Result<BoundPlane, MediaError> {
        let mut out: *mut CVMetalTexture = std::ptr::null_mut();
        // SAFETY: `out` is a valid pointer to a null-initialised slot; no texture-attribute
        // dictionary is passed. The caller has already established that `pixel_buffer` is
        // IOSurface-backed (see `native_frame_from_sample` on the GStreamer side).
        let status = unsafe {
            CVMetalTextureCache::create_texture_from_image(
                None,
                &self.cache,
                pixel_buffer,
                None,
                format,
                width,
                height,
                plane,
                NonNull::from(&mut out),
            )
        };
        if status != 0 {
            return Err(MediaError::Present(format!(
                "CVMetalTextureCacheCreateTextureFromImage failed for plane {plane} ({status})"
            )));
        }
        let handle = NonNull::new(out)
            .ok_or_else(|| MediaError::Present(format!("no CVMetalTexture for plane {plane}")))?;
        // SAFETY: `create_texture_from_image` returns a +1 reference we now own.
        let handle = unsafe { CFRetained::from_raw(handle) };
        let texture = CVMetalTextureGetTexture(&handle).ok_or_else(|| {
            MediaError::Present(format!(
                "CVMetalTexture for plane {plane} has no MTLTexture"
            ))
        })?;
        Ok(BoundPlane { handle, texture })
    }
}

/// The textures a single render pass samples.
struct BoundPlanes {
    y: Retained<ProtocolObject<dyn MTLTexture>>,
    chroma: Option<Retained<ProtocolObject<dyn MTLTexture>>>,
    u: Option<Retained<ProtocolObject<dyn MTLTexture>>>,
    v: Option<Retained<ProtocolObject<dyn MTLTexture>>>,
}

/// GPU YUV→RGB converter: a runtime-compiled shader plus a fullscreen-quad render pipeline per
/// plane layout that samples luma/chroma textures and writes the drawable directly.
///
/// The textures it samples are either aliased over a VideoToolbox IOSurface (zero copy) or uploaded
/// from CPU planes (the software fallback); the shader and the pipeline are identical either way,
/// which is what makes the two paths comparable.
struct GpuConverter {
    /// Render pipeline for the three-plane (I420) layout.
    pipeline_triplanar: Retained<ProtocolObject<dyn MTLRenderPipelineState>>,
    /// Render pipeline for the two-plane (NV12 / P010) layout.
    pipeline_biplanar: Retained<ProtocolObject<dyn MTLRenderPipelineState>>,
    /// Linear sampler used for chroma upscaling (and luma).
    sampler: Retained<ProtocolObject<dyn MTLSamplerState>>,
    /// Layout + luma dims of the currently-allocated *software* plane textures.
    layout: Option<(PlaneKind, u32, u32)>,
    /// Luma plane texture (software path only).
    y_tex: Option<Retained<ProtocolObject<dyn MTLTexture>>>,
    /// I420 U plane (software path only).
    u_tex: Option<Retained<ProtocolObject<dyn MTLTexture>>>,
    /// I420 V plane (software path only).
    v_tex: Option<Retained<ProtocolObject<dyn MTLTexture>>>,
    /// NV12 interleaved UV plane (software path only).
    uv_tex: Option<Retained<ProtocolObject<dyn MTLTexture>>>,
    /// Drawables successfully acquired via `nextDrawable()`, for the `photon-present:`
    /// diagnostic (see [`super::present::SurfaceDiagnostics`]).
    drawables_acquired: u64,
    /// Times `nextDrawable()` returned `nil` on this path.
    drawable_acquire_timeouts: u64,
}

impl GpuConverter {
    /// Compile the shader library and build both render pipelines + the sampler. Any failure
    /// (shader compile, missing function, pipeline build) is returned to the caller — it is never
    /// swallowed into a CPU fallback (MED-09).
    fn new(device: &ProtocolObject<dyn MTLDevice>) -> Result<Self, MediaError> {
        let source = NSString::from_str(YUV_SHADER_SOURCE);
        let library = device
            .newLibraryWithSource_options_error(&source, None)
            .map_err(|e| MediaError::Present(format!("shader compile failed: {e:?}")))?;

        let vertex_fn = library
            .newFunctionWithName(&NSString::from_str("v_fullscreen"))
            .ok_or_else(|| MediaError::Present("shader fn v_fullscreen missing".into()))?;
        let pipeline_triplanar = make_pipeline(device, &library, &vertex_fn, "f_triplanar")?;
        let pipeline_biplanar = make_pipeline(device, &library, &vertex_fn, "f_biplanar")?;

        let sampler_desc = MTLSamplerDescriptor::new();
        sampler_desc.setMinFilter(MTLSamplerMinMagFilter::Linear);
        sampler_desc.setMagFilter(MTLSamplerMinMagFilter::Linear);
        sampler_desc.setSAddressMode(MTLSamplerAddressMode::ClampToEdge);
        sampler_desc.setTAddressMode(MTLSamplerAddressMode::ClampToEdge);
        let sampler = device
            .newSamplerStateWithDescriptor(&sampler_desc)
            .ok_or_else(|| MediaError::Present("failed to create MTLSamplerState".into()))?;

        Ok(GpuConverter {
            pipeline_triplanar,
            pipeline_biplanar,
            sampler,
            layout: None,
            y_tex: None,
            u_tex: None,
            v_tex: None,
            uv_tex: None,
            drawables_acquired: 0,
            drawable_acquire_timeouts: 0,
        })
    }

    /// Software path: upload CPU planes into `shared` textures, then run the same shader.
    /// `fit` is the caller's [`FitScale::for_frame`] against the *drawable's* current backing
    /// size — this converter never sizes the layer itself (see the module's "Drawable sizing" docs
    /// and `CaMetalLayerSink::sync_backing_size`).
    #[allow(clippy::too_many_arguments)]
    fn render_planes(
        &mut self,
        device: &ProtocolObject<dyn MTLDevice>,
        queue: &ProtocolObject<dyn MTLCommandQueue>,
        layer: &CAMetalLayer,
        pixels: &FramePixels,
        params: &ColorParams,
        fit: FitScale,
        observer: Option<Arc<dyn PresentedObserver>>,
        capture_ntp64: Option<u64>,
        w: u32,
        h: u32,
    ) -> Result<(), MediaError> {
        let kind = match pixels {
            FramePixels::I420 { .. } => PlaneKind::I420,
            FramePixels::Nv12 { .. } => PlaneKind::Nv12,
        };
        self.ensure_planes(device, kind, w, h)?;
        self.upload_planes(pixels, w, h)?;

        let textures = BoundPlanes {
            y: tex_clone(&self.y_tex)?,
            chroma: match kind {
                PlaneKind::Nv12 => Some(tex_clone(&self.uv_tex)?),
                PlaneKind::I420 => None,
            },
            u: match kind {
                PlaneKind::I420 => Some(tex_clone(&self.u_tex)?),
                PlaneKind::Nv12 => None,
            },
            v: match kind {
                PlaneKind::I420 => Some(tex_clone(&self.v_tex)?),
                PlaneKind::Nv12 => None,
            },
        };
        self.encode(
            queue,
            layer,
            &textures,
            params,
            fit,
            kind == PlaneKind::I420,
            observer,
            capture_ntp64,
            Vec::new(),
            None,
        )
    }

    /// Encode and submit one fullscreen-quad render pass into the layer's next drawable.
    /// `fit` scales the quad to a centered sub-rectangle of the drawable so a frame whose
    /// aspect ratio differs from the (fixed, backing-pixel-sized) drawable is letterboxed rather
    /// than stretched — see [`FitScale`] and the module's "Drawable sizing" docs.
    ///
    /// `hold` carries `CVMetalTexture` handles that must outlive the GPU work; they are released in
    /// the command buffer's completion handler rather than at the end of this call, because Core
    /// Video would otherwise be free to recycle the binding while the GPU is still sampling it.
    #[allow(clippy::too_many_arguments)]
    fn encode(
        &mut self,
        queue: &ProtocolObject<dyn MTLCommandQueue>,
        layer: &CAMetalLayer,
        textures: &BoundPlanes,
        params: &ColorParams,
        fit: FitScale,
        triplanar: bool,
        observer: Option<Arc<dyn PresentedObserver>>,
        capture_ntp64: Option<u64>,
        hold: Vec<CFRetained<CVMetalTexture>>,
        flush_cache: Option<CFRetained<CVMetalTextureCache>>,
    ) -> Result<(), MediaError> {
        let pipeline = if triplanar {
            &self.pipeline_triplanar
        } else {
            &self.pipeline_biplanar
        };

        // Command buffer BEFORE the drawable (drawable-pool leak fix — see `upload_cpu`).
        let cmd = queue
            .commandBuffer()
            .ok_or_else(|| MediaError::Present("no command buffer".into()))?;
        let drawable = match layer.nextDrawable() {
            Some(drawable) => {
                self.drawables_acquired += 1;
                drawable
            }
            None => {
                self.drawable_acquire_timeouts += 1;
                // Silent otherwise: `nextDrawable()` returning `nil` (pool exhausted, or the
                // layer has zero drawableSize / is not currently in a window) is the single
                // biggest silent cause of a black surface with everything else healthy (present
                // worker never observes it — it only sees `Err` and reports a generic pipeline
                // failure). Loud here even though the caller also surfaces the error, because the
                // caller's message alone does not say *which* of the many `MediaError::Present`
                // sources this was.
                crate::log_line!(
                    "photon-present: CAMetalLayer.nextDrawable() returned nil (drawableSize={:?}, \
                     pixelFormat={:?}); frame dropped, pool likely exhausted or drawable is 0x0",
                    layer.drawableSize(),
                    layer.pixelFormat()
                );
                return Err(MediaError::Present(
                    "CAMetalLayer returned no drawable".into(),
                ));
            }
        };

        if !hold.is_empty() {
            // Release the `CVMetalTexture` bindings once the GPU has finished sampling them, then
            // flush the cache.
            //
            // Both halves matter. Dropping the handles at the end of `encode` would let Core Video
            // recycle a binding the GPU is still reading. Dropping them without the flush leaks the
            // *other* way: `CVMetalTextureCache` holds its own reference to every texture it has
            // vended and only releases them — and with them the IOSurfaces — when flushed. Without
            // a periodic flush the cache accumulates surfaces until VideoToolbox's pixel-buffer
            // pool is starved and the decoder stalls waiting for a free buffer.
            //
            // The state is behind a `Mutex` because the block must be `Fn`; it is uncontended (only
            // Metal's completion thread ever touches it) and taken exactly once per frame.
            let pending = std::sync::Mutex::new(Some((hold, flush_cache)));
            let handler = RcBlock::new(move |_: NonNull<ProtocolObject<dyn MTLCommandBuffer>>| {
                let Ok(mut pending) = pending.lock() else {
                    return;
                };
                let Some((hold, flush_cache)) = pending.take() else {
                    return;
                };
                drop(hold);
                if let Some(cache) = flush_cache {
                    cache.flush(0);
                }
            });
            // SAFETY: `handler` is a live block for the duration of this call; Metal copies it.
            unsafe { cmd.addCompletedHandler(RcBlock::as_ptr(&handler)) };
        }

        // Build a render pass targeting the drawable texture. Clear is a cheap safety net; the
        // fit quad covers the aspect-fit sub-rectangle exactly; the clear colour is the letterbox bars.
        let pass = MTLRenderPassDescriptor::new();
        // SAFETY: attachment 0 is always valid on a fresh render pass descriptor.
        let color0 = unsafe { pass.colorAttachments().objectAtIndexedSubscript(0) };
        color0.setTexture(Some(&drawable.texture()));
        color0.setLoadAction(MTLLoadAction::Clear);
        color0.setStoreAction(MTLStoreAction::Store);
        color0.setClearColor(MTLClearColor {
            red: 0.0,
            green: 0.0,
            blue: 0.0,
            alpha: 1.0,
        });

        // Once the drawable is acquired we MUST present it on every path so the pool recycles it.
        match cmd.renderCommandEncoderWithDescriptor(&pass) {
            Some(enc) => {
                enc.setRenderPipelineState(pipeline);
                // SAFETY: texture/sampler/buffer indices match the shader's `[[texture(n)]]`,
                // `[[sampler(0)]]`, vertex `[[buffer(0)]]` and fragment `[[buffer(0)]]` bindings
                // (separate argument tables per stage); `params` is a `#[repr(C)]` struct of eight
                // `f32`s matching `ColorParams`, `fit` a `#[repr(C)]` pair of `f32`s matching the
                // shader's `float2`.
                unsafe {
                    enc.setFragmentTexture_atIndex(Some(&textures.y), 0);
                    if triplanar {
                        enc.setFragmentTexture_atIndex(textures.u.as_deref(), 1);
                        enc.setFragmentTexture_atIndex(textures.v.as_deref(), 2);
                    } else {
                        enc.setFragmentTexture_atIndex(textures.chroma.as_deref(), 1);
                    }
                    enc.setFragmentSamplerState_atIndex(Some(&self.sampler), 0);
                    enc.setFragmentBytes_length_atIndex(
                        NonNull::from(params).cast::<std::ffi::c_void>(),
                        std::mem::size_of::<ColorParams>(),
                        0,
                    );
                    enc.setVertexBytes_length_atIndex(
                        NonNull::from(&fit).cast::<std::ffi::c_void>(),
                        std::mem::size_of::<FitScale>(),
                        0,
                    );
                    draw_fit_quad(&enc);
                }
                enc.endEncoding();
            }
            None => {
                crate::log_line!(
                    "media_shared: no render encoder; presenting drawable uncleared to avoid pool \
                     leak"
                );
            }
        }

        present_and_commit(&cmd, &drawable, observer, capture_ntp64);
        Ok(())
    }

    /// (Re)allocate the *software* plane textures when the layout or resolution changes. The
    /// steady-state path is a no-op, and the native path never calls this at all.
    fn ensure_planes(
        &mut self,
        device: &ProtocolObject<dyn MTLDevice>,
        kind: PlaneKind,
        w: u32,
        h: u32,
    ) -> Result<(), MediaError> {
        if self.layout == Some((kind, w, h)) {
            return Ok(());
        }
        let cw = w.div_ceil(2);
        let ch = h.div_ceil(2);
        // Y is full-res single-channel; chroma is quarter-res. NV12 packs U+V into one RG8 texture.
        self.y_tex = Some(make_plane_tex(device, MTLPixelFormat::R8Unorm, w, h)?);
        match kind {
            PlaneKind::I420 => {
                self.u_tex = Some(make_plane_tex(device, MTLPixelFormat::R8Unorm, cw, ch)?);
                self.v_tex = Some(make_plane_tex(device, MTLPixelFormat::R8Unorm, cw, ch)?);
                self.uv_tex = None;
            }
            PlaneKind::Nv12 => {
                self.uv_tex = Some(make_plane_tex(device, MTLPixelFormat::RG8Unorm, cw, ch)?);
                self.u_tex = None;
                self.v_tex = None;
            }
        }
        self.layout = Some((kind, w, h));
        Ok(())
    }

    /// Copy the frame's plane bytes into the (already correctly-sized) plane textures.
    fn upload_planes(&self, pixels: &FramePixels, w: u32, h: u32) -> Result<(), MediaError> {
        let cw = w.div_ceil(2);
        let ch = h.div_ceil(2);
        match pixels {
            FramePixels::I420 { y, u, v, .. } => {
                upload_plane(tex_ref(&self.y_tex)?, y, w, h, w as usize)?;
                upload_plane(tex_ref(&self.u_tex)?, u, cw, ch, cw as usize)?;
                upload_plane(tex_ref(&self.v_tex)?, v, cw, ch, cw as usize)?;
            }
            FramePixels::Nv12 { y, uv, .. } => {
                upload_plane(tex_ref(&self.y_tex)?, y, w, h, w as usize)?;
                // Interleaved UV: `cw*ch` texels of 2 bytes each ⇒ `cw*2` bytes/row.
                upload_plane(tex_ref(&self.uv_tex)?, uv, cw, ch, cw as usize * 2)?;
            }
        }
        Ok(())
    }
}

/// The CPU-convert path's own tiny render pipeline: samples the whole-frame BGRA staging texture
/// straight through the aspect-fit vertex shader, so this path can present into a drawable that
/// no longer matches the frame's own dimensions without a same-size blit (see `upload_cpu`'s
/// doc comment and the module's "Drawable sizing" docs).
///
/// Built independently of [`GpuConverter`] (and only on first use) because this renderer is
/// needed exactly when `GpuConverter` is *not* built — the CPU convert only runs under the
/// explicit `QUASAR_GPU_CONVERT=off` operator override.
struct PassthroughRenderer {
    pipeline: Retained<ProtocolObject<dyn MTLRenderPipelineState>>,
    sampler: Retained<ProtocolObject<dyn MTLSamplerState>>,
}

impl PassthroughRenderer {
    fn new(device: &ProtocolObject<dyn MTLDevice>) -> Result<Self, MediaError> {
        let source = NSString::from_str(PASSTHROUGH_SHADER_SOURCE);
        let library = device
            .newLibraryWithSource_options_error(&source, None)
            .map_err(|e| {
                MediaError::Present(format!("passthrough shader compile failed: {e:?}"))
            })?;
        let vertex_fn = library
            .newFunctionWithName(&NSString::from_str("v_fullscreen"))
            .ok_or_else(|| MediaError::Present("shader fn v_fullscreen missing".into()))?;
        let pipeline = make_pipeline(device, &library, &vertex_fn, "f_passthrough")?;

        let sampler_desc = MTLSamplerDescriptor::new();
        sampler_desc.setMinFilter(MTLSamplerMinMagFilter::Linear);
        sampler_desc.setMagFilter(MTLSamplerMinMagFilter::Linear);
        sampler_desc.setSAddressMode(MTLSamplerAddressMode::ClampToEdge);
        sampler_desc.setTAddressMode(MTLSamplerAddressMode::ClampToEdge);
        let sampler = device
            .newSamplerStateWithDescriptor(&sampler_desc)
            .ok_or_else(|| MediaError::Present("failed to create MTLSamplerState".into()))?;

        Ok(PassthroughRenderer { pipeline, sampler })
    }
}

/// Borrow an allocated plane texture, erroring rather than panicking if it is unexpectedly absent.
fn tex_ref(
    slot: &Option<Retained<ProtocolObject<dyn MTLTexture>>>,
) -> Result<&ProtocolObject<dyn MTLTexture>, MediaError> {
    slot.as_deref()
        .ok_or_else(|| MediaError::Present("plane texture not allocated".into()))
}

/// Clone (retain) an allocated plane texture handle for the render pass.
fn tex_clone(
    slot: &Option<Retained<ProtocolObject<dyn MTLTexture>>>,
) -> Result<Retained<ProtocolObject<dyn MTLTexture>>, MediaError> {
    slot.clone()
        .ok_or_else(|| MediaError::Present("plane texture not allocated".into()))
}

/// Create one CPU-writable (`shared`) single/dual-channel plane texture for shader sampling.
fn make_plane_tex(
    device: &ProtocolObject<dyn MTLDevice>,
    format: MTLPixelFormat,
    w: u32,
    h: u32,
) -> Result<Retained<ProtocolObject<dyn MTLTexture>>, MediaError> {
    // SAFETY: a standard 2D descriptor with valid (>0) dimensions.
    let desc = unsafe {
        MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(
            format,
            w.max(1) as usize,
            h.max(1) as usize,
            false,
        )
    };
    desc.setStorageMode(MTLStorageMode::Shared);
    desc.setUsage(MTLTextureUsage::ShaderRead);
    device
        .newTextureWithDescriptor(&desc)
        .ok_or_else(|| MediaError::Present("failed to create plane MTLTexture".into()))
}

/// Upload `src` (tightly packed, `bytes_per_row * h` bytes) into `tex` via `replaceRegion`.
fn upload_plane(
    tex: &ProtocolObject<dyn MTLTexture>,
    src: &[u8],
    w: u32,
    h: u32,
    bytes_per_row: usize,
) -> Result<(), MediaError> {
    let needed = bytes_per_row * h as usize;
    if src.len() < needed {
        return Err(MediaError::Present(format!(
            "short plane: have {} bytes, need {needed}",
            src.len()
        )));
    }
    let ptr = NonNull::new(src.as_ptr() as *mut std::ffi::c_void)
        .ok_or_else(|| MediaError::Present("empty plane buffer".into()))?;
    // SAFETY: `region` matches the texture dimensions, `src` holds at least `bytes_per_row * h`
    // bytes (checked above), and `bytes_per_row` matches the plane's row stride.
    unsafe {
        tex.replaceRegion_mipmapLevel_withBytes_bytesPerRow(region_2d(w, h), 0, ptr, bytes_per_row);
    }
    Ok(())
}

/// Issue the one draw every presenter shares: the aspect-fit quad (a 4-vertex triangle strip), no vertex buffer
/// (positions are generated from `vertex_id` in `v_fullscreen`).
///
/// # Safety
/// `enc` must have a pipeline whose vertex stage is `v_fullscreen` bound, with the `fit` uniform
/// in vertex buffer 0 and the fragment resources it samples already set.
unsafe fn draw_fit_quad(enc: &ProtocolObject<dyn MTLRenderCommandEncoder>) {
    unsafe { enc.drawPrimitives_vertexStart_vertexCount(MTLPrimitiveType::TriangleStrip, 0, 4) };
}

/// Build a render pipeline for `vertex_fn` + the named fragment function, targeting a BGRA8 drawable.
fn make_pipeline(
    device: &ProtocolObject<dyn MTLDevice>,
    library: &ProtocolObject<dyn MTLLibrary>,
    vertex_fn: &ProtocolObject<dyn MTLFunction>,
    fragment_name: &str,
) -> Result<Retained<ProtocolObject<dyn MTLRenderPipelineState>>, MediaError> {
    let fragment_fn = library
        .newFunctionWithName(&NSString::from_str(fragment_name))
        .ok_or_else(|| MediaError::Present(format!("shader fn {fragment_name} missing")))?;
    let desc = MTLRenderPipelineDescriptor::new();
    desc.setVertexFunction(Some(vertex_fn));
    desc.setFragmentFunction(Some(&fragment_fn));
    // SAFETY: color attachment 0 always exists on a fresh pipeline descriptor.
    let color0 = unsafe { desc.colorAttachments().objectAtIndexedSubscript(0) };
    color0.setPixelFormat(MTLPixelFormat::BGRA8Unorm);
    device
        .newRenderPipelineStateWithDescriptor_error(&desc)
        .map_err(|e| MediaError::Present(format!("pipeline build failed ({fragment_name}): {e:?}")))
}

/// The one `v_fullscreen` vertex stage (plus its `VOut` interface struct), shared by every
/// shader source so the aspect-fit geometry cannot drift between the YUV and passthrough
/// pipelines. A macro rather than a `const` because `concat!` only accepts literals.
macro_rules! v_fullscreen_msl {
    () => {
        r#"struct VOut {
    float4 pos [[position]];
    float2 uv;
};

vertex VOut v_fullscreen(uint vid [[vertex_id]], constant float2 &fit [[buffer(0)]]) {
    // Exact quad (4-vertex triangle strip) that, unscaled, covers the whole clip volume; uv is
    // derived from the *unscaled* vertex position so screen-top (clip y=+1) samples texture row 0
    // (matching the CPU convert's top-left origin) regardless of `fit`. Scaling the position by
    // `fit` (<=1 on the letterboxed axis) shrinks the quad to a centered, aspect-correct
    // sub-rectangle of the drawable, the fit the module's "Drawable sizing" docs describe. The quad
    // has no geometry beyond its corners, so every rasterized fragment has uv in [0,1] and the
    // letterbox bars keep the clear colour on all four sides (an oversized triangle spills past
    // clip +1 on the top/right and smears the edge row/column into those bars).
    // `fit == (1,1)` covers the full surface exactly.
    float2 p[4] = { float2(-1.0, -1.0), float2(1.0, -1.0), float2(-1.0, 1.0), float2(1.0, 1.0) };
    float2 base = p[vid];
    VOut o;
    o.uv = float2(base.x * 0.5 + 0.5, 0.5 - base.y * 0.5);
    o.pos = float4(base.x * fit.x, base.y * fit.y, 0.0, 1.0);
    return o;
}
"#
    };
}

/// The YUV→RGB shader.
///
/// The matrix is **not** baked in: `ColorParams` arrives as a fragment uniform derived per frame
/// from the decoder's caps, so the same two pipelines serve BT.601/709/2020, limited/full range and
/// 8- or 10-bit samples. Both fragment entry points sample normalized `[0,1]` texels and scale them
/// into the `[0,255]` domain the coefficients operate in.
const YUV_SHADER_SOURCE: &str = concat!(
    r#"#include <metal_stdlib>
using namespace metal;

"#,
    v_fullscreen_msl!(),
    r#"
struct ColorParams {
    float y_bias;
    float y_scale;
    float v_to_r;
    float u_to_g;
    float v_to_g;
    float u_to_b;
    float sample_scale;
    float chroma_center;
};


static inline float3 yuv_to_rgb(float y, float u, float v, constant ColorParams &c) {
    float yf = (y - c.y_bias) * c.y_scale;
    float uf = u - c.chroma_center;
    float vf = v - c.chroma_center;
    float r = yf + c.v_to_r * vf;
    float g = yf + c.u_to_g * uf + c.v_to_g * vf;
    float b = yf + c.u_to_b * uf;
    return saturate(float3(r, g, b) / 255.0);
}

fragment float4 f_triplanar(VOut in [[stage_in]],
                            texture2d<float> yTex [[texture(0)]],
                            texture2d<float> uTex [[texture(1)]],
                            texture2d<float> vTex [[texture(2)]],
                            sampler samp [[sampler(0)]],
                            constant ColorParams &c [[buffer(0)]]) {
    float y = yTex.sample(samp, in.uv).r * c.sample_scale;
    float u = uTex.sample(samp, in.uv).r * c.sample_scale;
    float v = vTex.sample(samp, in.uv).r * c.sample_scale;
    return float4(yuv_to_rgb(y, u, v, c), 1.0);
}

fragment float4 f_biplanar(VOut in [[stage_in]],
                           texture2d<float> yTex [[texture(0)]],
                           texture2d<float> uvTex [[texture(1)]],
                           sampler samp [[sampler(0)]],
                           constant ColorParams &c [[buffer(0)]]) {
    float y = yTex.sample(samp, in.uv).r * c.sample_scale;
    float2 uv = uvTex.sample(samp, in.uv).rg * c.sample_scale;
    return float4(yuv_to_rgb(y, uv.x, uv.y, c), 1.0);
}
"#
);

/// The CPU-convert passthrough shader: [`PassthroughRenderer`]'s own copy of `v_fullscreen` (kept
/// as a separate compilation unit so the CPU convert path — the one build that never has a
/// [`GpuConverter`] — does not depend on it) plus a fragment stage that samples an already-BGRA
/// texture straight through with no YUV math.
const PASSTHROUGH_SHADER_SOURCE: &str = concat!(
    r#"#include <metal_stdlib>
using namespace metal;

"#,
    v_fullscreen_msl!(),
    r#"
fragment float4 f_passthrough(VOut in [[stage_in]],
                              texture2d<float> rgbaTex [[texture(0)]],
                              sampler samp [[sampler(0)]]) {
    return rgbaTex.sample(samp, in.uv);
}
"#
);

/// Convert one decoded 4:2:0 frame to packed BGRA8 (`b,g,r,a` per pixel) in `out`.
///
/// The CPU reference convert. It uses the same [`ColorParams`] the shader reads, so the two paths
/// share one matrix by construction rather than by copied constants.
fn convert_to_bgra(pixels: &FramePixels, params: &ColorParams, out: &mut [u8]) {
    match pixels {
        FramePixels::I420 {
            width,
            height,
            y,
            u,
            v,
        } => {
            let w = *width as usize;
            let h = *height as usize;
            let cw = (*width).div_ceil(2) as usize;
            for j in 0..h {
                for i in 0..w {
                    // Defensive: a short/malformed plane must never panic the render thread.
                    let yy = y.get(j * w + i).copied().unwrap_or(0) as f32;
                    let ci = (j / 2) * cw + (i / 2);
                    let uu = u.get(ci).copied().unwrap_or(128) as f32;
                    let vv = v.get(ci).copied().unwrap_or(128) as f32;
                    write_bgra(out, (j * w + i) * 4, yy, uu, vv, params);
                }
            }
        }
        FramePixels::Nv12 {
            width,
            height,
            y,
            uv,
        } => {
            let w = *width as usize;
            let h = *height as usize;
            let cw = (*width).div_ceil(2) as usize;
            for j in 0..h {
                for i in 0..w {
                    let yy = y.get(j * w + i).copied().unwrap_or(0) as f32;
                    let ci = ((j / 2) * cw + (i / 2)) * 2;
                    let uu = uv.get(ci).copied().unwrap_or(128) as f32;
                    let vv = uv.get(ci + 1).copied().unwrap_or(128) as f32;
                    write_bgra(out, (j * w + i) * 4, yy, uu, vv, params);
                }
            }
        }
    }
}

/// Write one YUV sample as BGRA8 at byte offset `o` in `out`, using `params`.
#[inline]
fn write_bgra(out: &mut [u8], o: usize, y: f32, u: f32, v: f32, params: &ColorParams) {
    let yf = (y - params.y_bias) * params.y_scale;
    let uf = u - params.chroma_center;
    let vf = v - params.chroma_center;
    let r = yf + params.v_to_r * vf;
    let g = yf + params.u_to_g * uf + params.v_to_g * vf;
    let b = yf + params.u_to_b * uf;
    out[o] = clamp8(b);
    out[o + 1] = clamp8(g);
    out[o + 2] = clamp8(r);
    out[o + 3] = 255;
}

/// Clamp a float channel to a `u8`.
#[inline]
fn clamp8(x: f32) -> u8 {
    if x <= 0.0 {
        0
    } else if x >= 255.0 {
        255
    } else {
        x as u8
    }
}

/// Whether a `CVPixelBuffer` is IOSurface-backed, i.e. eligible for the zero-copy texture binding.
///
/// A pixel buffer that is *not* IOSurface-backed can still be bound through `CVMetalTextureCache`,
/// but only by copying — so the engine checks this before claiming a frame cost no copies.
///
/// Declared directly rather than pulled from `objc2-core-video`'s IOSurface module: that binding
/// returns a typed `IOSurfaceRef` and would drag in a whole extra framework crate, when all this
/// call needs is "is there one".
pub fn is_io_surface_backed(pixel_buffer: &CVPixelBuffer) -> bool {
    extern "C-unwind" {
        fn CVPixelBufferGetIOSurface(pixel_buffer: &CVPixelBuffer) -> *mut std::ffi::c_void;
    }
    // SAFETY: `CVPixelBufferGetIOSurface` is a plain CoreVideo getter over a live pixel buffer; it
    // returns a borrowed (unretained) IOSurface or null, and we only test the pointer.
    !unsafe { CVPixelBufferGetIOSurface(pixel_buffer) }.is_null()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media_shared::present::ColorTransfer;

    fn approx(a: f32, b: f32, tol: f32, what: &str) {
        assert!((a - b).abs() <= tol, "{what}: {a} vs {b}");
    }

    #[test]
    fn derived_bt709_limited_matches_the_verified_cpu_constants() {
        // Parity guard: the generic Kr/Kb derivation must reproduce the BT.709 limited-range
        // constants the visually-verified CPU convert shipped with. If the derivation ever drifts,
        // every frame's colors drift with it.
        let derived = ColorParams::for_frame(&FrameColorimetry::default());
        let reference = bt709_limited_8bit();
        approx(derived.y_bias, reference.y_bias, 1e-6, "y_bias");
        approx(derived.y_scale, reference.y_scale, 1e-4, "y_scale");
        approx(derived.v_to_r, reference.v_to_r, 1e-4, "v_to_r");
        approx(derived.u_to_g, reference.u_to_g, 1e-4, "u_to_g");
        approx(derived.v_to_g, reference.v_to_g, 1e-4, "v_to_g");
        approx(derived.u_to_b, reference.u_to_b, 1e-4, "u_to_b");
        approx(derived.sample_scale, 255.0, 1e-6, "sample_scale");
    }

    #[test]
    fn full_range_drops_the_studio_expansions() {
        let params = ColorParams::for_frame(&FrameColorimetry {
            range: ColorRange::Full,
            ..FrameColorimetry::default()
        });
        approx(params.y_bias, 0.0, 1e-6, "y_bias");
        approx(params.y_scale, 1.0, 1e-6, "y_scale");
        // Full-range BT.709 V→R is 2*(1-Kr) with no 255/224 chroma expansion.
        approx(params.v_to_r, 1.574_8, 1e-4, "v_to_r");
    }

    #[test]
    fn bt2020_and_bt601_differ_from_bt709() {
        let bt709 = ColorParams::for_frame(&FrameColorimetry::default());
        for matrix in [ColorMatrix::Bt601, ColorMatrix::Bt2020] {
            let other = ColorParams::for_frame(&FrameColorimetry {
                matrix,
                ..FrameColorimetry::default()
            });
            assert_ne!(
                other.v_to_r, bt709.v_to_r,
                "{matrix:?} must not reuse the BT.709 matrix"
            );
        }
    }

    #[test]
    fn ten_bit_scales_p010_high_aligned_samples_into_the_byte_domain() {
        let params = ColorParams::for_frame(&FrameColorimetry {
            bit_depth: 10,
            transfer: ColorTransfer::Pq,
            matrix: ColorMatrix::Bt2020,
            ..FrameColorimetry::default()
        });
        approx(params.sample_scale, 65_535.0 / 256.0, 1e-3, "sample_scale");
        // A mid-grey 10-bit code (512) stored high-aligned is (512 << 6) / 65535 normalized; it
        // must land on ~128 in the byte domain the coefficients use.
        let normalized = ((512u32 << 6) as f32) / 65_535.0;
        approx(normalized * params.sample_scale, 128.0, 0.5, "mid grey");
    }

    #[test]
    fn shader_declares_the_uniform_the_rust_struct_pushes() {
        // The fragment uniform is bound by raw bytes, so a field added on one side and not the
        // other is a silent miscolor. Assert both entry points take the uniform and that the
        // declared field list matches `ColorParams`.
        assert!(YUV_SHADER_SOURCE.contains("constant ColorParams &c [[buffer(0)]]"));
        assert!(YUV_SHADER_SOURCE.contains("vertex VOut v_fullscreen"));
        assert!(YUV_SHADER_SOURCE.contains("fragment float4 f_triplanar"));
        assert!(YUV_SHADER_SOURCE.contains("fragment float4 f_biplanar"));
        // The vertex stage's own uniform: `FitScale` is a `#[repr(C)]` pair of `f32`s, exactly the
        // `float2` `v_fullscreen` declares as its `buffer(0)` (a separate argument table from the
        // fragment stage's own `buffer(0)` above).
        assert!(YUV_SHADER_SOURCE.contains("constant float2 &fit [[buffer(0)]]"));
        assert_eq!(std::mem::size_of::<FitScale>(), 2 * 4);
        // The CPU-convert path compiles its own copy of `v_fullscreen` (it has no `GpuConverter`
        // to share this one with) plus a passthrough fragment stage — same contract.
        assert!(PASSTHROUGH_SHADER_SOURCE.contains("constant float2 &fit [[buffer(0)]]"));
        assert!(PASSTHROUGH_SHADER_SOURCE.contains("fragment float4 f_passthrough"));
        for field in [
            "y_bias",
            "y_scale",
            "v_to_r",
            "u_to_g",
            "v_to_g",
            "u_to_b",
            "sample_scale",
            "chroma_center",
        ] {
            assert!(
                YUV_SHADER_SOURCE.contains(&format!("float {field};")),
                "shader ColorParams is missing {field}"
            );
        }
        // Eight `f32`s, tightly packed — the layout `setFragmentBytes` hands to the shader.
        assert_eq!(std::mem::size_of::<ColorParams>(), 8 * 4);
    }

    #[test]
    fn surface_layout_comes_from_the_core_video_format_code() {
        // The IOSurface's format code fixes the sample width *and* the code range. Deriving the
        // texture formats from caps instead would render a '420f' full-range surface with
        // limited-range constants — visibly washed out, with nothing in the evidence to say why.
        let video_8 = surface_layout(u32::from_be_bytes(*b"420v")).expect("'420v' is supported");
        assert_eq!(video_8.luma_format, MTLPixelFormat::R8Unorm);
        assert_eq!(video_8.chroma_format, MTLPixelFormat::RG8Unorm);
        assert_eq!(video_8.bit_depth, 8);
        assert_eq!(video_8.range, ColorRange::Limited);

        let full_8 = surface_layout(u32::from_be_bytes(*b"420f")).expect("'420f' is supported");
        assert_eq!(full_8.range, ColorRange::Full);
        assert_eq!(full_8.luma_format, MTLPixelFormat::R8Unorm);

        let video_10 = surface_layout(u32::from_be_bytes(*b"x420")).expect("'x420' is supported");
        assert_eq!(video_10.luma_format, MTLPixelFormat::R16Unorm);
        assert_eq!(video_10.chroma_format, MTLPixelFormat::RG16Unorm);
        assert_eq!(video_10.bit_depth, 10);
        assert_eq!(video_10.range, ColorRange::Limited);

        let full_10 = surface_layout(u32::from_be_bytes(*b"xf20")).expect("'xf20' is supported");
        assert_eq!(full_10.bit_depth, 10);
        assert_eq!(full_10.range, ColorRange::Full);

        // A packed or RGB surface needs different plane bindings and a different shader, so it is
        // an error rather than a guess.
        assert!(surface_layout(u32::from_be_bytes(*b"BGRA")).is_none());
        assert_eq!(fourcc(u32::from_be_bytes(*b"420v")), "420v");
    }

    #[test]
    fn full_range_surface_selects_full_range_constants() {
        // The end-to-end consequence of the check above: the same matrix, different range, must
        // produce different conversion constants.
        let limited = surface_layout(u32::from_be_bytes(*b"420v")).expect("'420v'");
        let full = surface_layout(u32::from_be_bytes(*b"420f")).expect("'420f'");
        let base = FrameColorimetry::default();
        let limited = ColorParams::for_frame(&FrameColorimetry {
            range: limited.range,
            bit_depth: limited.bit_depth,
            ..base
        });
        let full = ColorParams::for_frame(&FrameColorimetry {
            range: full.range,
            bit_depth: full.bit_depth,
            ..base
        });
        approx(limited.y_bias, 16.0, 1e-6, "limited y_bias");
        approx(full.y_bias, 0.0, 1e-6, "full y_bias");
        assert_ne!(limited.y_scale, full.y_scale);
    }

    #[test]
    fn smpte240m_has_its_own_luma_weights() {
        // Close to BT.601 but not equal; folding it in would tint every SMPTE 240M frame.
        let bt601 = ColorParams::for_frame(&FrameColorimetry {
            matrix: ColorMatrix::Bt601,
            ..FrameColorimetry::default()
        });
        let smpte = ColorParams::for_frame(&FrameColorimetry {
            matrix: ColorMatrix::Smpte240m,
            ..FrameColorimetry::default()
        });
        assert_ne!(bt601.v_to_r, smpte.v_to_r);
        // Kr = 0.212 ⇒ V→R = 2*(1-Kr)*255/224.
        approx(
            smpte.v_to_r,
            2.0 * (1.0 - 0.212) * 255.0 / 224.0,
            1e-4,
            "v_to_r",
        );
    }

    #[test]
    fn bgra_buffer_has_expected_shape_and_opaque_alpha() {
        let w = 4u32;
        let h = 2u32;
        let pixels = FramePixels::I420 {
            width: w,
            height: h,
            y: vec![128; (w * h) as usize],
            u: vec![128; 2],
            v: vec![128; 2],
        };
        let mut out = vec![0u8; (w * h * 4) as usize];
        convert_to_bgra(&pixels, &bt709_limited_8bit(), &mut out);
        assert_eq!(out.len(), (w * h * 4) as usize);
        for px in out.as_chunks::<4>().0 {
            assert_eq!(px[3], 255);
        }
    }

    #[test]
    fn nv12_converts_without_panicking() {
        let pixels = FramePixels::Nv12 {
            width: 2,
            height: 2,
            y: vec![200; 4],
            uv: vec![128; 2], // one chroma sample (2 bytes) for the 2x2 block
        };
        let mut out = vec![0u8; 16];
        convert_to_bgra(&pixels, &bt709_limited_8bit(), &mut out);
        // Bright luma, neutral chroma -> near-white; alpha opaque.
        assert!(out[2] > 180, "expected bright red channel, got {}", out[2]);
    }

    #[test]
    fn env_disables_gpu_parses_common_falsey_values() {
        for (val, expect) in [
            ("off", true),
            ("0", true),
            ("false", true),
            ("NO", true),
            ("on", false),
            ("1", false),
            ("", false),
        ] {
            std::env::set_var("QUASAR_GPU_CONVERT", val);
            assert_eq!(env_disables_gpu(), expect, "value {val:?}");
        }
        std::env::remove_var("QUASAR_GPU_CONVERT");
        assert!(!env_disables_gpu());
    }

    // --- Drawable sizing: the pure mappings the whole fix hinges on ---------------------------
    //
    // `backing_pixel_size` and `FitScale::for_frame` are the two calculations that replace "pin
    // drawableSize to the decoded frame" with "pin it to the surface's own backing pixels, and
    // fit the frame into it in the shader". Both are plain math over primitives, tested here
    // without touching Metal/CoreAnimation at all.

    #[test]
    fn backing_pixel_size_scales_bounds_by_contents_scale() {
        // The regression's own numbers: a 3024x1898-backing-pixel window at 2x scale is a
        // 1512x949-point layer.
        assert_eq!(backing_pixel_size(1512.0, 949.0, 2.0), (3024, 1898));
        assert_eq!(backing_pixel_size(1280.0, 720.0, 1.0), (1280, 720));
    }

    #[test]
    fn backing_pixel_size_never_hands_metal_a_zero_dimension() {
        // A layer with no layout pass yet (bounds all-zero) must not produce a 0x0 drawableSize —
        // that is the documented cause of `nextDrawable()` returning nil forever.
        assert_eq!(backing_pixel_size(0.0, 0.0, 2.0), (1, 1));
        assert_eq!(backing_pixel_size(-1.0, 100.0, 2.0), (1, 200));
    }

    #[test]
    fn fit_scale_is_identity_when_frame_and_drawable_share_an_aspect_ratio() {
        let fit = FitScale::for_frame(1920, 1080, 3840, 2160);
        assert_eq!(fit, FitScale { x: 1.0, y: 1.0 });
    }

    #[test]
    fn fit_scale_letterboxes_a_wider_frame_than_its_drawable() {
        // A 16:9 stream (2560x1440) into a taller-than-wide 3024x1898 (~1.594:1) window: the frame
        // is relatively wider, so it must span the full width and shrink on height — this is
        // exactly the regression's own numbers.
        let fit = FitScale::for_frame(2560, 1440, 3024, 1898);
        assert_eq!(
            fit.x, 1.0,
            "frame is relatively wider: must span the drawable's full width"
        );
        assert!(
            fit.y < 1.0,
            "frame is relatively wider: height must shrink to letterbox, got {}",
            fit.y
        );
        let expected_y = (3024.0 / 1898.0) / (2560.0 / 1440.0);
        assert!(
            (fit.y as f64 - expected_y).abs() < 1e-4,
            "fit.y {} vs expected {expected_y}",
            fit.y
        );
    }

    #[test]
    fn fit_scale_pillarboxes_a_taller_frame_than_its_drawable() {
        // A portrait 1080x1920 stream into a landscape 1920x1080 drawable: the frame is relatively
        // taller, so it must span the full height and shrink on width.
        let fit = FitScale::for_frame(1080, 1920, 1920, 1080);
        assert_eq!(
            fit.y, 1.0,
            "frame is relatively taller: must span the drawable's full height"
        );
        assert!(
            fit.x < 1.0,
            "frame is relatively taller: width must shrink to pillarbox, got {}",
            fit.x
        );
    }

    #[test]
    fn fit_scale_is_never_more_than_identity_regardless_of_which_axis_shrinks() {
        for (fw, fh, dw, dh) in [
            (2560u32, 1440u32, 3024u32, 1898u32),
            (1080, 1920, 1920, 1080),
            (1, 1, 4096, 4096),
            (4096, 1, 1, 4096),
        ] {
            let fit = FitScale::for_frame(fw, fh, dw, dh);
            assert!(
                fit.x > 0.0 && fit.x <= 1.0,
                "{fw}x{fh} in {dw}x{dh}: fit.x {}",
                fit.x
            );
            assert!(
                fit.y > 0.0 && fit.y <= 1.0,
                "{fw}x{fh} in {dw}x{dh}: fit.y {}",
                fit.y
            );
        }
    }

    #[test]
    fn fit_scale_degenerate_input_is_identity_not_a_division_by_zero() {
        assert_eq!(
            FitScale::for_frame(0, 1080, 1920, 1080),
            FitScale { x: 1.0, y: 1.0 }
        );
        assert_eq!(
            FitScale::for_frame(1920, 1080, 0, 1080),
            FitScale { x: 1.0, y: 1.0 }
        );
    }

    // --- Engine-level: a real `CAMetalLayer` rebind picks up the surface's backing size --------

    /// `MTLCreateSystemDefaultDevice` needs a real GPU; absent on some hosted CI VMs and sandboxes
    /// with no GPU passthrough (same caveat as `skip_without_hardware_decode` in the GStreamer
    /// engine tests). On a developer machine or self-hosted runner it resolves and the test runs.
    fn skip_without_metal_device(test: &str) -> bool {
        if objc2_metal::MTLCreateSystemDefaultDevice().is_some() {
            return false;
        }
        crate::log_line!(
            "SKIP {test}: MTLCreateSystemDefaultDevice() returned nil on this host. Expected in a \
             GPU-less CI sandbox; on a machine with a GPU the test runs and asserts."
        );
        true
    }

    /// Render a solid-colour BGRA frame through the real passthrough pipeline and the shared
    /// `draw_fit_quad` into an offscreen `drawable_w x drawable_h` target cleared to black, with
    /// the `fit` for a `frame_w x frame_h` stream. Returns tightly packed BGRA8 bytes.
    fn render_passthrough_offscreen(
        frame_w: u32,
        frame_h: u32,
        drawable_w: u32,
        drawable_h: u32,
        frame_bgra: [u8; 4],
    ) -> Vec<u8> {
        let device = objc2_metal::MTLCreateSystemDefaultDevice().expect("metal device");
        let queue = device.newCommandQueue().expect("queue");
        let renderer = PassthroughRenderer::new(&device).expect("passthrough renderer");
        let make = |w: u32, h: u32, usage| {
            // SAFETY: standard 2D descriptor with non-zero dimensions.
            let desc = unsafe {
                MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(
                    MTLPixelFormat::BGRA8Unorm,
                    w as usize,
                    h as usize,
                    false,
                )
            };
            desc.setStorageMode(MTLStorageMode::Shared);
            desc.setUsage(usage);
            device.newTextureWithDescriptor(&desc).expect("texture")
        };
        let region = |w: u32, h: u32| MTLRegion {
            origin: objc2_metal::MTLOrigin { x: 0, y: 0, z: 0 },
            size: objc2_metal::MTLSize {
                width: w as usize,
                height: h as usize,
                depth: 1,
            },
        };
        let src = make(frame_w, frame_h, MTLTextureUsage::ShaderRead);
        let dst = make(drawable_w, drawable_h, MTLTextureUsage::RenderTarget);
        let pixels: Vec<u8> = frame_bgra
            .iter()
            .copied()
            .cycle()
            .take(frame_w as usize * frame_h as usize * 4)
            .collect();
        // SAFETY: `pixels` holds exactly `frame_w * frame_h * 4` bytes matching the region.
        unsafe {
            src.replaceRegion_mipmapLevel_withBytes_bytesPerRow(
                region(frame_w, frame_h),
                0,
                NonNull::new(pixels.as_ptr() as *mut std::ffi::c_void).unwrap(),
                frame_w as usize * 4,
            );
        }
        let fit = FitScale::for_frame(frame_w, frame_h, drawable_w, drawable_h);

        let cmd = queue.commandBuffer().expect("command buffer");
        let pass = MTLRenderPassDescriptor::new();
        // SAFETY: attachment 0 is always valid on a fresh render pass descriptor.
        let color0 = unsafe { pass.colorAttachments().objectAtIndexedSubscript(0) };
        color0.setTexture(Some(&dst));
        color0.setLoadAction(MTLLoadAction::Clear);
        color0.setStoreAction(MTLStoreAction::Store);
        color0.setClearColor(MTLClearColor {
            red: 0.0,
            green: 0.0,
            blue: 0.0,
            alpha: 1.0,
        });
        let enc = cmd
            .renderCommandEncoderWithDescriptor(&pass)
            .expect("render encoder");
        enc.setRenderPipelineState(&renderer.pipeline);
        // SAFETY: bindings match `PASSTHROUGH_SHADER_SOURCE`, as in `upload_cpu`.
        unsafe {
            enc.setFragmentTexture_atIndex(Some(&src), 0);
            enc.setFragmentSamplerState_atIndex(Some(&renderer.sampler), 0);
            enc.setVertexBytes_length_atIndex(
                NonNull::from(&fit).cast::<std::ffi::c_void>(),
                std::mem::size_of::<FitScale>(),
                0,
            );
            draw_fit_quad(&enc);
        }
        enc.endEncoding();
        cmd.commit();
        cmd.waitUntilCompleted();

        let mut out = vec![0u8; drawable_w as usize * drawable_h as usize * 4];
        // SAFETY: `out` holds `drawable_w * drawable_h * 4` bytes, matching the region read.
        unsafe {
            dst.getBytes_bytesPerRow_fromRegion_mipmapLevel(
                NonNull::new(out.as_mut_ptr().cast::<std::ffi::c_void>()).unwrap(),
                drawable_w as usize * 4,
                region(drawable_w, drawable_h),
                0,
            );
        }
        out
    }

    fn px(buf: &[u8], w: u32, x: u32, y: u32) -> [u8; 4] {
        let i = (y as usize * w as usize + x as usize) * 4;
        [buf[i], buf[i + 1], buf[i + 2], buf[i + 3]]
    }

    #[test]
    fn letterbox_bars_stay_clear_top_and_bottom() {
        if skip_without_metal_device("letterbox_bars_stay_clear_top_and_bottom") {
            return;
        }
        const FRAME: [u8; 4] = [10, 20, 200, 255]; // BGRA: a saturated red-ish frame
        const CLEAR: [u8; 4] = [0, 0, 0, 255];

        // Letterbox: 16:9 frame in a 200x200 drawable -> fit.y = 0.5625, bars of ~44px.
        let (dw, dh) = (200u32, 200u32);
        let buf = render_passthrough_offscreen(160, 90, dw, dh, FRAME);
        assert_eq!(
            px(&buf, dw, 100, 100),
            FRAME,
            "letterbox: centre is the frame"
        );
        for y in [2u32, 10, 40] {
            assert_eq!(
                px(&buf, dw, 100, y),
                CLEAR,
                "letterbox: top bar row {y} must be clear"
            );
            assert_eq!(
                px(&buf, dw, 100, dh - 1 - y),
                CLEAR,
                "letterbox: bottom bar row {y} from the bottom must be clear"
            );
        }
    }

    #[test]
    fn pillarbox_bars_stay_clear_left_and_right() {
        if skip_without_metal_device("pillarbox_bars_stay_clear_left_and_right") {
            return;
        }
        const FRAME: [u8; 4] = [10, 20, 200, 255];
        const CLEAR: [u8; 4] = [0, 0, 0, 255];
        let (dw, dh) = (200u32, 200u32);
        // A 9:16 frame in a square drawable.
        let buf = render_passthrough_offscreen(90, 160, dw, dh, FRAME);
        assert_eq!(
            px(&buf, dw, 100, 100),
            FRAME,
            "pillarbox: centre is the frame"
        );
        // Every pixel of both bars (a px of margin around the 43.75..156.25 image edge), on every
        // row: the old oversized triangle smeared the whole right bar over the lower rows (up to the
        // image edge at the top), so check every bar pixel rather than a few columns.
        for y in 0..dh {
            for x in (0..43u32).chain(157..dw) {
                assert_eq!(
                    px(&buf, dw, x, y),
                    CLEAR,
                    "pillarbox: bar pixel ({x},{y}) must be clear"
                );
            }
        }
    }

    #[test]
    fn full_fit_quad_covers_the_whole_surface_corners_included() {
        if skip_without_metal_device("full_fit_quad_covers_the_whole_surface_corners_included") {
            return;
        }
        const FRAME: [u8; 4] = [10, 20, 200, 255];
        let buf = render_passthrough_offscreen(160, 90, 160, 90, FRAME);
        for (x, y) in [(0, 0), (159, 0), (0, 89), (159, 89)] {
            assert_eq!(px(&buf, 160, x, y), FRAME, "full-fit corner ({x},{y})");
        }
    }

    #[test]
    fn bind_and_reconfigure_pin_drawable_size_to_the_layers_own_backing_pixels() {
        if skip_without_metal_device(
            "bind_and_reconfigure_pin_drawable_size_to_the_layers_own_backing_pixels",
        ) {
            return;
        }
        use objc2_core_foundation::{CGPoint, CGRect};

        let layer = CAMetalLayer::new();
        layer.setBounds(CGRect {
            origin: CGPoint { x: 0.0, y: 0.0 },
            size: CGSize {
                width: 1280.0,
                height: 720.0,
            },
        });
        layer.setContentsScale(2.0);
        let ptr = Retained::as_ptr(&layer) as u64;

        // Bind: `drawableSize` must already be the layer's own backing pixels (2560x1440), not
        // anything derived from a frame — no frame has even arrived yet.
        let mut sink = unsafe { CaMetalLayerSink::from_layer_ptr(ptr) }
            .expect("a real CAMetalLayer + system Metal device must build a sink");
        let bound = sink.surface_diagnostics().drawable_size;
        assert_eq!(
            bound,
            (2560, 1440),
            "drawableSize at bind must be bounds x contentsScale, not a frame size"
        );

        // The window resizes and the shell rebinds (a fullscreen toggle / display move): the
        // regression this fixes is `drawableSize` then getting overwritten back to whatever the
        // *next decoded frame's* resolution is (e.g. a 2560x1440 stream) instead of following the
        // window. Simulate that shape here without decoding anything: change the layer's own
        // bounds first (as the real `viewDidChangeBackingProperties`/`layout()` path does before
        // calling into Rust), then reconfigure.
        layer.setBounds(CGRect {
            origin: CGPoint { x: 0.0, y: 0.0 },
            size: CGSize {
                width: 1512.0,
                height: 949.0,
            },
        });
        sink.reconfigure_surface(3024, 1898);
        let rebound = sink.surface_diagnostics().drawable_size;
        assert_eq!(
            rebound,
            (3024, 1898),
            "a reconfigure must resync drawableSize to the layer's new backing pixels, not stay \
             pinned to whatever a decoded frame's own resolution happens to be"
        );
    }
}
