//! The backdrop blur behind a glass surface, as a GPUI Metal custom draw (`crate::glass`).
//!
//! GPUI's Metal renderer ends its render pass at a custom primitive, calls the draw with the
//! frame's command buffer and drawable, and resumes with a `Load` pass after it
//! (`gpui_apple::custom_metal`). The primitive's draw order sits above everything painted before
//! that overlaps it, so at that point the drawable holds what is behind the surface. Per surface:
//!
//! 1. blit the surface's rectangle plus three standard deviations of margin out of the drawable;
//! 2. box-downsample it by a power of two (so the Gaussian runs at 4.5 to 9 px of deviation);
//! 3. a horizontal and a vertical Gaussian pass, with weights computed here on the CPU;
//! 4. composite into the drawable inside the rounded shape: the blurred backdrop saturated, the
//!    tint over it, the top edge over that, anti-aliased against the untouched copy at the edge
//!    and mixed by the surface's opacity.
//!
//! **Determinism.** The snapshots are compared across Macs, so the GPU's own rounding must not
//! move a pixel by more than one level: the Gaussian weights come from the CPU (no `exp` on the
//! GPU) and the library is compiled with fast math off. The snapshot gate still allows ±1 per
//! channel on screens that draw glass (README, "Screen snapshots").
//!
//! A surface over the stream (`Style::backed`) is not blurred here: its backdrop is a system view
//! (`backdrop_host`), so this draws only the tint and the edge. A drawable that cannot be read
//! (`framebufferOnly`, which the app turns off only while blurred glass is on screen,
//! [`set_readable`]) gets `glass-fallback` instead. Everything is premultiplied, as GPUI's
//! drawable is.

use quasar_client_core::timing::{Duration, Instant};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use gpui::{Bounds, CustomDraw, CustomDrawId, Pixels};
use gpui_macos::{MetalCustomDraw, MetalCustomDrawAdapter};
use metal::{
    CommandBufferRef, CompileOptions, DeviceRef, MTLBlendFactor, MTLLoadAction, MTLOrigin,
    MTLPixelFormat, MTLPrimitiveType, MTLScissorRect, MTLSize, MTLStorageMode, MTLStoreAction,
    MTLTextureUsage, MTLViewport, RenderPassDescriptor, RenderPipelineDescriptor,
    RenderPipelineState, Texture, TextureDescriptor, TextureRef,
};

use crate::glass::Style;

const SHADER: &str = include_str!("glass.metal");

/// The registered draw for `style` at `scale` (window points to device pixels), registering it
/// the first time. Cached by value: a frame's surfaces are a handful of styles. The cache is
/// least-recently-used by frame (`glass::frame_number`): past [`DRAW_CAP`] entries the oldest are
/// unregistered, but never one used in the frame being painted, so a long fade can never paint
/// an id that is gone.
pub fn draw_for(style: Style, scale: f32) -> CustomDrawId {
    let key = Key::of(&style, scale);
    let frame = crate::glass::frame_number();
    DRAWS.with(|draws| {
        let mut draws = draws.borrow_mut();
        if let Some(entry) = draws.get_mut(&key) {
            entry.1 = frame;
            return entry.0;
        }
        if draws.len() >= DRAW_CAP {
            evict(&mut draws, frame);
        }
        let draw: Rc<dyn MetalCustomDraw> = Rc::new(GlassDraw { style, scale });
        let id = gpui::register_custom_draw(Rc::new(MetalCustomDrawAdapter(draw)));
        draws.insert(key, (id, frame));
        id
    })
}

/// Unregister the least recently used draws, down to three quarters of the cap, sparing every
/// draw used in `frame`.
fn evict(draws: &mut HashMap<Key, (CustomDrawId, u64)>, frame: u64) {
    let mut stale: Vec<(u64, Key)> = draws
        .iter()
        .filter(|(_, (_, used))| *used < frame)
        .map(|(key, (_, used))| (*used, *key))
        .collect();
    stale.sort_by_key(|(used, _)| *used);
    let excess = draws.len().saturating_sub(DRAW_CAP * 3 / 4);
    for (_, key) in stale.into_iter().take(excess) {
        if let Some((id, _)) = draws.remove(&key) {
            gpui::unregister_custom_draw(id);
        }
    }
}

/// Distinct styles kept registered (a fade runs through up to 65 opacities per surface).
const DRAW_CAP: usize = 256;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct Key([u32; 17]);

impl Key {
    fn of(style: &Style, scale: f32) -> Key {
        Key([
            style.tint,
            style.fallback,
            style.edge,
            style.radii[0].to_bits(),
            style.radii[1].to_bits(),
            style.radii[2].to_bits(),
            style.radii[3].to_bits(),
            style.blur.to_bits(),
            style.saturate.to_bits(),
            style.edge_w.to_bits(),
            style.opacity.to_bits(),
            scale.to_bits(),
            style.clip[0].to_bits(),
            style.clip[1].to_bits(),
            style.clip[2].to_bits(),
            style.clip[3].to_bits(),
            u32::from(style.backed),
        ])
    }
}

thread_local! {
    static DRAWS: RefCell<HashMap<Key, (CustomDrawId, u64)>> = RefCell::new(HashMap::new());
    static GPU: RefCell<Option<Gpu>> = const { RefCell::new(None) };
}

struct GlassDraw {
    style: Style,
    /// Window points to device pixels, as the window was when the surface painted.
    scale: f32,
}

impl CustomDraw for GlassDraw {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

impl MetalCustomDraw for GlassDraw {
    fn draw_metal(
        &self,
        device: &DeviceRef,
        command_buffer: &CommandBufferRef,
        drawable: &TextureRef,
        bounds: Bounds<Pixels>,
        scale_factor: f32,
    ) {
        let Some(plan) = Plan::new(
            &self.style,
            self.scale,
            bounds,
            scale_factor,
            drawable.width(),
            drawable.height(),
        ) else {
            return;
        };
        GPU.with(|gpu| {
            let mut gpu = gpu.borrow_mut();
            if gpu
                .as_ref()
                .is_none_or(|gpu| gpu.device_id != device.registry_id())
            {
                match Gpu::new(device) {
                    Ok(made) => *gpu = Some(made),
                    Err(error) => {
                        crate::log_line!("photon: glass shaders failed: {error}");
                        return;
                    }
                }
            }
            let Some(gpu) = gpu.as_mut() else { return };
            if self.style.backed {
                gpu.fill(
                    command_buffer,
                    drawable,
                    &plan,
                    &self.style,
                    self.style.tint,
                );
            } else if drawable.framebuffer_only() {
                gpu.fill(
                    command_buffer,
                    drawable,
                    &plan,
                    &self.style,
                    self.style.fallback,
                );
            } else {
                gpu.blur(device, command_buffer, drawable, &plan, &self.style);
            }
        });
    }
}

/// Drop the scratch textures when no blur has run for `idle` (after sign-out, or a session with
/// no HUD). Called after each paint; the next blur allocates them again.
pub fn release_idle(idle: Duration) {
    GPU.with(|gpu| {
        if let Some(gpu) = gpu.borrow_mut().as_mut() {
            if gpu.holds_textures() && gpu.last_blur.elapsed() >= idle {
                gpu.copy = None;
                gpu.small = [None, None];
            }
        }
    });
}

/// Whether the scratch textures are held (for tests and the bench).
pub fn holds_textures() -> bool {
    GPU.with(|gpu| gpu.borrow().as_ref().is_some_and(Gpu::holds_textures))
}

/// The GPU time of each frame (automation builds: the glass bench, README "Glass"). The bench
/// paints [`probe`] once per frame, glass or not, so both runs are timed alike.
#[cfg(feature = "automation")]
pub mod timing {
    use std::ptr::NonNull;
    use std::rc::Rc;
    use std::sync::Mutex;

    use block2::RcBlock;
    use gpui::{Bounds, CustomDraw, CustomDrawId, Pixels};
    use gpui_macos::{MetalCustomDraw, MetalCustomDrawAdapter};
    use metal::{CommandBufferRef, DeviceRef, TextureRef};
    use objc2::runtime::AnyObject;

    static GPU_MS: Mutex<Vec<f64>> = Mutex::new(Vec::new());

    thread_local! {
        static PROBE: CustomDrawId = gpui::register_custom_draw(Rc::new(MetalCustomDrawAdapter(
            Rc::new(Probe) as Rc<dyn MetalCustomDraw>,
        )));
    }

    struct Probe;

    impl CustomDraw for Probe {
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }
    }

    impl MetalCustomDraw for Probe {
        fn draw_metal(
            &self,
            _: &DeviceRef,
            command_buffer: &CommandBufferRef,
            _: &TextureRef,
            _: Bounds<Pixels>,
            _: f32,
        ) {
            watch(command_buffer);
        }
    }

    /// The draw that times the frame it is painted in.
    pub fn probe() -> CustomDrawId {
        PROBE.with(|id| *id)
    }

    /// Record `command_buffer`'s GPU time when it completes.
    fn watch(command_buffer: &CommandBufferRef) {
        let block = RcBlock::new(|buffer: NonNull<AnyObject>| {
            // SAFETY: Metal hands the completed `MTLCommandBuffer`; both are plain getters.
            let (start, end): (f64, f64) = unsafe {
                let buffer = buffer.as_ref();
                (
                    objc2::msg_send![buffer, GPUStartTime],
                    objc2::msg_send![buffer, GPUEndTime],
                )
            };
            if end > start {
                if let Ok(mut times) = GPU_MS.lock() {
                    if times.len() < 100_000 {
                        times.push((end - start) * 1000.0);
                    }
                }
            }
        });
        // SAFETY: both pointee types are views of the same Objective-C block pointer ABI (as
        // GPUI's own renderer passes its completion block).
        unsafe {
            command_buffer.add_completed_handler(&*RcBlock::as_ptr(&block).cast());
        }
    }

    /// The GPU times (ms) recorded since the last call.
    pub fn take() -> Vec<f64> {
        GPU_MS
            .lock()
            .map(|mut times| std::mem::take(&mut *times))
            .unwrap_or_default()
    }
}

/// Where one surface's passes read and write, in device pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Plan {
    /// What is drawn: the painted bounds (the surface clipped by its ancestors' content mask),
    /// clipped to the drawable: x, y, width, height (scissor).
    pub rect: [u64; 4],
    /// The whole surface, for its rounded shape (it extends past `rect` where it is clipped).
    pub shape: [f32; 4],
    /// The region copied out: `rect` plus margin, clipped to the drawable.
    pub capture: [u64; 4],
    /// Downsample factor (a power of two).
    pub factor: u64,
    /// The downsampled size of the capture.
    pub small: [u64; 2],
    /// Gaussian deviation in downsampled pixels, and the kernel's half-width.
    pub sigma: f32,
    pub radius: i32,
    /// Device pixels per window point.
    pub scale: f32,
}

/// The least deviation, in downsampled pixels, the factor leaves: the downsample's box stays well
/// inside the Gaussian, and the kernel stays short (about 15 to 30 taps).
const MIN_SIGMA: f32 = 4.5;
/// The longest half-kernel the weights buffer carries.
pub const MAX_RADIUS: i32 = 40;

impl Plan {
    /// `bounds` (the painted, clipped bounds) arrive in the renderer's units (`bounds ×
    /// scale_factor` is device pixels); the style is in window points (`× scale`).
    pub fn new(
        style: &Style,
        scale: f32,
        bounds: Bounds<Pixels>,
        scale_factor: f32,
        width: u64,
        height: u64,
    ) -> Option<Plan> {
        let x = f32::from(bounds.origin.x) * scale_factor;
        let y = f32::from(bounds.origin.y) * scale_factor;
        let w = f32::from(bounds.size.width) * scale_factor;
        let h = f32::from(bounds.size.height) * scale_factor;
        let [left, top, right, bottom] = style.clip.map(|inset| inset * scale);
        let shape = [x - left, y - top, w + left + right, h + top + bottom];
        let (max_x, max_y) = (width as f32, height as f32);
        let clip = |lo: f32, hi: f32, max: f32| (lo.clamp(0.0, max), hi.clamp(0.0, max));
        let (x0, x1) = clip(x.floor(), (x + w).ceil(), max_x);
        let (y0, y1) = clip(y.floor(), (y + h).ceil(), max_y);
        if x1 <= x0 || y1 <= y0 {
            return None;
        }
        let sigma_px = (style.blur * scale).max(0.0);
        let margin = (sigma_px * 3.0).ceil();
        let (cx0, cx1) = clip(x0 - margin, x1 + margin, max_x);
        let (cy0, cy1) = clip(y0 - margin, y1 + margin, max_y);
        let mut factor = 1u64;
        while sigma_px / (factor * 2) as f32 >= MIN_SIGMA && factor < 16 {
            factor *= 2;
        }
        let capture = [
            cx0 as u64,
            cy0 as u64,
            (cx1 - cx0) as u64,
            (cy1 - cy0) as u64,
        ];
        let small = [
            capture[2].div_ceil(factor).max(1),
            capture[3].div_ceil(factor).max(1),
        ];
        let sigma = sigma_px / factor as f32;
        Some(Plan {
            rect: [x0 as u64, y0 as u64, (x1 - x0) as u64, (y1 - y0) as u64],
            shape,
            capture,
            factor,
            small,
            sigma,
            radius: ((sigma * 3.0).ceil() as i32).min(MAX_RADIUS),
            scale,
        })
    }

    /// The normalised half-kernel, `weights[|i|]` for `i` in `-radius..=radius`, on the CPU so
    /// every GPU sums the same numbers.
    pub fn weights(&self) -> Vec<f32> {
        let sigma = f64::from(self.sigma.max(f32::EPSILON));
        let raw: Vec<f64> = (0..=self.radius)
            .map(|i| (-0.5 * f64::from(i * i) / (sigma * sigma)).exp())
            .collect();
        let total = raw[0] + 2.0 * raw[1..].iter().sum::<f64>();
        raw.iter().map(|w| (w / total) as f32).collect()
    }
}

/// The pipelines and the scratch textures (grown, dropped when idle) for one device.
struct Gpu {
    device_id: u64,
    down: RenderPipelineState,
    blur: RenderPipelineState,
    composite: RenderPipelineState,
    fill: RenderPipelineState,
    copy: Option<Texture>,
    small: [Option<Texture>; 2],
    last_blur: Instant,
}

#[repr(C)]
struct DownUniforms {
    src_extent: [f32; 2],
    factor: f32,
    _pad: f32,
}

#[repr(C)]
struct BlurUniforms {
    dir: [f32; 2],
    extent: [f32; 2],
    radius: i32,
    _pad: i32,
    _pad2: [f32; 2],
}

#[repr(C)]
struct CompositeUniforms {
    rect: [f32; 4],
    radii: [f32; 4],
    tint: [f32; 4],
    edge: [f32; 4],
    capture_origin: [f32; 2],
    small_extent: [f32; 2],
    copy_extent: [f32; 2],
    factor: f32,
    saturate: f32,
    edge_w: f32,
    opacity: f32,
    _pad: [f32; 2],
}

/// A packed straight RGBA token as premultiplied floats.
pub fn premultiplied(rgba: u32) -> [f32; 4] {
    let channel = |shift: u32| ((rgba >> shift) & 0xff) as f32 / 255.0;
    let a = channel(0);
    [channel(24) * a, channel(16) * a, channel(8) * a, a]
}

impl Gpu {
    fn new(device: &DeviceRef) -> Result<Gpu, String> {
        let options = CompileOptions::new();
        // Fast math lets each GPU reassociate and approximate; the snapshots need the same
        // numbers everywhere.
        options.set_fast_math_enabled(false);
        let library = device.new_library_with_source(SHADER, &options)?;
        let vertex = library.get_function("glass_vertex", None)?;
        let pipeline = |fragment: &str, blended: bool| -> Result<RenderPipelineState, String> {
            let fragment = library.get_function(fragment, None)?;
            let descriptor = RenderPipelineDescriptor::new();
            descriptor.set_vertex_function(Some(&vertex));
            descriptor.set_fragment_function(Some(&fragment));
            let attachment = descriptor
                .color_attachments()
                .object_at(0)
                .ok_or("no colour attachment")?;
            attachment.set_pixel_format(MTLPixelFormat::BGRA8Unorm);
            if blended {
                attachment.set_blending_enabled(true);
                attachment.set_source_rgb_blend_factor(MTLBlendFactor::One);
                attachment.set_destination_rgb_blend_factor(MTLBlendFactor::OneMinusSourceAlpha);
                attachment.set_source_alpha_blend_factor(MTLBlendFactor::One);
                attachment.set_destination_alpha_blend_factor(MTLBlendFactor::OneMinusSourceAlpha);
            }
            device.new_render_pipeline_state(&descriptor)
        };
        Ok(Gpu {
            device_id: device.registry_id(),
            down: pipeline("glass_down", false)?,
            blur: pipeline("glass_blur", false)?,
            composite: pipeline("glass_composite", false)?,
            fill: pipeline("glass_fill", true)?,
            copy: None,
            small: [None, None],
            last_blur: Instant::now(),
        })
    }

    fn holds_textures(&self) -> bool {
        self.copy.is_some() || self.small.iter().any(Option::is_some)
    }

    fn blur(
        &mut self,
        device: &DeviceRef,
        command_buffer: &CommandBufferRef,
        drawable: &TextureRef,
        plan: &Plan,
        style: &Style,
    ) {
        self.last_blur = Instant::now();
        let copy = grown(
            device,
            &mut self.copy,
            plan.capture[2],
            plan.capture[3],
            MTLTextureUsage::ShaderRead,
        );
        let usage = MTLTextureUsage::ShaderRead | MTLTextureUsage::RenderTarget;
        let a = grown(
            device,
            &mut self.small[0],
            plan.small[0],
            plan.small[1],
            usage,
        );
        let b = grown(
            device,
            &mut self.small[1],
            plan.small[0],
            plan.small[1],
            usage,
        );

        let blit = command_buffer.new_blit_command_encoder();
        blit.copy_from_texture(
            drawable,
            0,
            0,
            MTLOrigin {
                x: plan.capture[0],
                y: plan.capture[1],
                z: 0,
            },
            MTLSize {
                width: plan.capture[2],
                height: plan.capture[3],
                depth: 1,
            },
            &copy,
            0,
            0,
            MTLOrigin { x: 0, y: 0, z: 0 },
        );
        blit.end_encoding();

        let small_extent = [plan.small[0] as f32, plan.small[1] as f32];
        let down = DownUniforms {
            src_extent: [plan.capture[2] as f32, plan.capture[3] as f32],
            factor: plan.factor as f32,
            _pad: 0.0,
        };
        pass(
            command_buffer,
            &a,
            plan.small,
            &self.down,
            &[&copy],
            &down,
            None,
        );
        let weights = plan.weights();
        for (dir, from, to) in [([1.0, 0.0], &a, &b), ([0.0, 1.0], &b, &a)] {
            let uniforms = BlurUniforms {
                dir,
                extent: small_extent,
                radius: plan.radius,
                _pad: 0,
                _pad2: [0.0; 2],
            };
            pass(
                command_buffer,
                to,
                plan.small,
                &self.blur,
                &[from],
                &uniforms,
                Some(&weights),
            );
        }

        let uniforms = composite_uniforms(plan, style, style.tint, small_extent);
        let encoder = drawable_pass(command_buffer, drawable, plan);
        encoder.set_render_pipeline_state(&self.composite);
        encoder.set_fragment_texture(0, Some(&copy));
        encoder.set_fragment_texture(1, Some(&a));
        set_bytes(encoder, 0, &uniforms);
        encoder.draw_primitives(MTLPrimitiveType::Triangle, 0, 3);
        encoder.end_encoding();
    }

    /// No blur here: `tint` and the edge in the shape, blended over the drawable (a surface over
    /// the stream, whose backdrop is the system's; or a drawable that cannot be read).
    fn fill(
        &mut self,
        command_buffer: &CommandBufferRef,
        drawable: &TextureRef,
        plan: &Plan,
        style: &Style,
        tint: u32,
    ) {
        let uniforms = composite_uniforms(plan, style, tint, [1.0, 1.0]);
        let encoder = drawable_pass(command_buffer, drawable, plan);
        encoder.set_render_pipeline_state(&self.fill);
        set_bytes(encoder, 0, &uniforms);
        encoder.draw_primitives(MTLPrimitiveType::Triangle, 0, 3);
        encoder.end_encoding();
    }
}

fn composite_uniforms(
    plan: &Plan,
    style: &Style,
    tint: u32,
    small_extent: [f32; 2],
) -> CompositeUniforms {
    let s = plan.scale;
    CompositeUniforms {
        rect: plan.shape,
        radii: style.radii.map(|r| r * s),
        tint: premultiplied(tint),
        edge: premultiplied(style.edge),
        capture_origin: [plan.capture[0] as f32, plan.capture[1] as f32],
        small_extent,
        copy_extent: [plan.capture[2] as f32, plan.capture[3] as f32],
        factor: plan.factor as f32,
        saturate: style.saturate,
        edge_w: style.edge_w * s,
        opacity: style.opacity,
        _pad: [0.0; 2],
    }
}

/// A texture at least `width × height`, reusing the last one when it is big enough.
fn grown(
    device: &DeviceRef,
    slot: &mut Option<Texture>,
    width: u64,
    height: u64,
    usage: MTLTextureUsage,
) -> Texture {
    if let Some(texture) = slot.as_ref() {
        if texture.width() >= width && texture.height() >= height {
            return texture.clone();
        }
    }
    let (width, height) = (
        slot.as_ref().map_or(width, |t| t.width().max(width)),
        slot.as_ref().map_or(height, |t| t.height().max(height)),
    );
    let descriptor = TextureDescriptor::new();
    descriptor.set_width(width.max(1));
    descriptor.set_height(height.max(1));
    descriptor.set_pixel_format(MTLPixelFormat::BGRA8Unorm);
    descriptor.set_usage(usage);
    descriptor.set_storage_mode(MTLStorageMode::Private);
    let texture = device.new_texture(&descriptor);
    *slot = Some(texture.clone());
    texture
}

/// A full-target pass into `target`'s top-left `size` (its scratch area).
fn pass<U>(
    command_buffer: &CommandBufferRef,
    target: &TextureRef,
    size: [u64; 2],
    pipeline: &RenderPipelineState,
    inputs: &[&TextureRef],
    uniforms: &U,
    weights: Option<&[f32]>,
) {
    let descriptor = RenderPassDescriptor::new();
    let Some(attachment) = descriptor.color_attachments().object_at(0) else {
        return;
    };
    attachment.set_texture(Some(target));
    attachment.set_load_action(MTLLoadAction::DontCare);
    attachment.set_store_action(MTLStoreAction::Store);
    let encoder = command_buffer.new_render_command_encoder(descriptor);
    encoder.set_render_pipeline_state(pipeline);
    encoder.set_viewport(MTLViewport {
        originX: 0.0,
        originY: 0.0,
        width: size[0] as f64,
        height: size[1] as f64,
        znear: 0.0,
        zfar: 1.0,
    });
    encoder.set_scissor_rect(MTLScissorRect {
        x: 0,
        y: 0,
        width: size[0],
        height: size[1],
    });
    for (index, input) in inputs.iter().enumerate() {
        encoder.set_fragment_texture(index as u64, Some(input));
    }
    set_bytes(encoder, 0, uniforms);
    if let Some(weights) = weights {
        encoder.set_fragment_bytes(
            1,
            std::mem::size_of_val(weights) as u64,
            weights.as_ptr().cast(),
        );
    }
    encoder.draw_primitives(MTLPrimitiveType::Triangle, 0, 3);
    encoder.end_encoding();
}

/// A `Load` pass on the drawable, scissored to the surface.
fn drawable_pass<'a>(
    command_buffer: &'a CommandBufferRef,
    drawable: &TextureRef,
    plan: &Plan,
) -> &'a metal::RenderCommandEncoderRef {
    let descriptor = RenderPassDescriptor::new();
    if let Some(attachment) = descriptor.color_attachments().object_at(0) {
        attachment.set_texture(Some(drawable));
        attachment.set_load_action(MTLLoadAction::Load);
        attachment.set_store_action(MTLStoreAction::Store);
    }
    let encoder = command_buffer.new_render_command_encoder(descriptor);
    encoder.set_viewport(MTLViewport {
        originX: 0.0,
        originY: 0.0,
        width: drawable.width() as f64,
        height: drawable.height() as f64,
        znear: 0.0,
        zfar: 1.0,
    });
    encoder.set_scissor_rect(MTLScissorRect {
        x: plan.rect[0],
        y: plan.rect[1],
        width: plan.rect[2],
        height: plan.rect[3],
    });
    encoder
}

fn set_bytes<U>(encoder: &metal::RenderCommandEncoderRef, index: u64, uniforms: &U) {
    encoder.set_fragment_bytes(
        index,
        std::mem::size_of::<U>() as u64,
        (uniforms as *const U).cast(),
    );
}

/// Set `framebufferOnly` on GPUI's `CAMetalLayer` (the backing layer of its view) to the
/// opposite of `readable`. Readable only while blurred glass is on screen: a drawable the blur can
/// read costs Core Animation its direct-to-display path and the GPU its framebuffer compression,
/// so every other frame (browse with no glass, a stream with no HUD, the solid look) goes back to
/// `framebufferOnly`. Answers what the layer is now; `None` while GPUI's view has no layer yet
/// (the caller tries again at its next paint).
pub fn set_readable(gpui_view: &objc2_app_kit::NSView, readable: bool) -> Option<bool> {
    use objc2_quartz_core::CAMetalLayer;
    let layer = gpui_view.layer()?;
    let layer = layer.downcast::<CAMetalLayer>().ok()?;
    if layer.framebufferOnly() == readable {
        layer.setFramebufferOnly(!readable);
    }
    Some(!layer.framebufferOnly())
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{point, px, size};

    fn style() -> Style {
        Style {
            tint: 0x171c_249e,
            fallback: 0x171c_24e6,
            edge: 0xeef3_f824,
            radii: [15.0; 4],
            blur: 22.0,
            saturate: 1.5,
            edge_w: 1.0,
            opacity: 1.0,
            clip: [0.0; 4],
            backed: false,
        }
    }

    /// 22 pt at 2× is 44 px of deviation: an eighth-size pass at 5.5 px, a 17-tap half-width,
    /// and the copy reaches 132 px (3σ) past the surface on every side the drawable allows.
    #[test]
    fn the_plan_downsamples_to_a_short_kernel() {
        let bounds = Bounds {
            origin: point(px(400.0), px(72.0)),
            size: size(px(640.0), px(400.0)),
        };
        let plan = Plan::new(&style(), 2.0, bounds, 2.0, 2880, 1800).unwrap();
        assert_eq!(plan.factor, 8);
        assert_eq!(plan.sigma, 5.5);
        assert_eq!(plan.radius, 17);
        assert_eq!(plan.rect, [800, 144, 1280, 800]);
        assert_eq!(plan.shape, [800.0, 144.0, 1280.0, 800.0]);
        assert_eq!(plan.capture, [668, 12, 1280 + 264, 800 + 132 + 132]);
        assert_eq!(
            plan.small,
            [(1280 + 264u64).div_ceil(8), 1064u64.div_ceil(8)]
        );
    }

    /// A clipped surface draws only its painted part, with the whole surface's shape.
    #[test]
    fn a_clipped_surface_keeps_its_shape() {
        let bounds = Bounds {
            origin: point(px(400.0), px(72.0)),
            size: size(px(100.0), px(50.0)),
        };
        let clipped = Style {
            clip: [10.0, 0.0, 30.0, 5.0],
            ..style()
        };
        let plan = Plan::new(&clipped, 2.0, bounds, 2.0, 2880, 1800).unwrap();
        assert_eq!(plan.rect, [800, 144, 200, 100]);
        assert_eq!(plan.shape, [780.0, 144.0, 280.0, 110.0]);
    }

    /// The weights sum to one and fall away from the centre.
    #[test]
    fn the_weights_are_normalised() {
        let bounds = Bounds {
            origin: point(px(0.0), px(0.0)),
            size: size(px(100.0), px(100.0)),
        };
        let plan = Plan::new(&style(), 2.0, bounds, 2.0, 2880, 1800).unwrap();
        let weights = plan.weights();
        assert_eq!(weights.len(), plan.radius as usize + 1);
        let total: f32 = weights[0] + 2.0 * weights[1..].iter().sum::<f32>();
        assert!((total - 1.0).abs() < 1e-5, "{total}");
        assert!(weights.windows(2).all(|pair| pair[0] > pair[1]));
    }

    /// The snapshot renderer hands bounds already in device pixels with a scale factor of 1; the
    /// window's scale still sets the deviation.
    #[test]
    fn headless_bounds_give_the_same_plan() {
        let window = Bounds {
            origin: point(px(400.0), px(72.0)),
            size: size(px(640.0), px(400.0)),
        };
        let device = Bounds {
            origin: point(px(800.0), px(144.0)),
            size: size(px(1280.0), px(800.0)),
        };
        assert_eq!(
            Plan::new(&style(), 2.0, window, 2.0, 2880, 1800),
            Plan::new(&style(), 2.0, device, 1.0, 2880, 1800)
        );
    }

    #[test]
    fn a_surface_off_the_drawable_draws_nothing() {
        let bounds = Bounds {
            origin: point(px(5000.0), px(0.0)),
            size: size(px(100.0), px(100.0)),
        };
        assert!(Plan::new(&style(), 2.0, bounds, 2.0, 2880, 1800).is_none());
    }

    #[test]
    fn tokens_premultiply() {
        assert_eq!(premultiplied(0xff00_00ff), [1.0, 0.0, 0.0, 1.0]);
        let [r, g, b, a] = premultiplied(0xffff_ff80);
        assert!((a - 128.0 / 255.0).abs() < 1e-6);
        assert_eq!([r, g, b], [a, a, a]);
    }

    /// A fade longer than the cache: every draw a frame paints is still registered when the frame
    /// is drawn, so the surface is never missing (transparent) for a frame.
    #[test]
    fn a_long_fade_never_loses_a_frames_draws() {
        for step in 0..(DRAW_CAP * 4) {
            crate::glass::begin_frame();
            let ids: Vec<CustomDrawId> = (0..3)
                .map(|surface| {
                    let style = Style {
                        opacity: (step % 64) as f32 / 64.0,
                        radii: [surface as f32 + (step / 64) as f32; 4],
                        ..style()
                    };
                    draw_for(style, 2.0)
                })
                .collect();
            for id in ids {
                assert!(
                    gpui::lookup_custom_draw(id).is_some(),
                    "step {step}: a draw this frame painted was unregistered"
                );
            }
        }
        DRAWS.with(|draws| assert!(draws.borrow().len() <= DRAW_CAP));
    }

    /// The shaders compile on this Mac's GPU (they are compiled at run time).
    #[test]
    fn shaders_compile() {
        let Some(device) = metal::Device::system_default() else {
            return;
        };
        Gpu::new(&device).expect("glass shaders compile");
    }
}
