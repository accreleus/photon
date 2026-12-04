//! Modes B and C: the picture drawn inside GPUI's own wgpu frame, through the fork's
//! `WgpuCustomDraw` hook, at the video element's place in the scene (so GPUI's HUD draws over it).
//!
//! Both read planar I420 straight out of a storage buffer in the fragment shader (BT.709 limited
//! range), one texel per pixel: VA's VPP has already scaled the picture to the element's device
//! size. What differs is how the bytes get into that buffer:
//!
//! - **B**: the VPP output DMABuf (linear I420) is imported as a `VkBuffer`
//!   (`VK_EXT_external_memory_dma_buf`, which the fork's wgpu-hal enables) and bound directly: no
//!   copy at all after the VPP pass. Imports are cached per pooled surface (by inode).
//! - **C**: the VPP downloads to system memory and `queue.write_buffer` uploads it: two full-frame
//!   copies through the CPU.
//!
//! Tiled NV12 straight from the decoder would need `VK_EXT_image_drm_format_modifier`, which the
//! pinned wgpu-hal does not enable (see the spike report).

use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::sync::Arc;

use anyhow::{anyhow, Context as _};
use ash::vk;
use gpui::{Bounds, CustomDraw, Pixels};
use gpui_wgpu::{wgpu, WgpuContext, WgpuCustomDraw};
use parking_lot::Mutex;

use crate::pipeline::dma_frame;
use crate::stats::Stats;
use crate::wayland::Wl;
use crate::Frame;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Upload {
    /// Mode B.
    DmaBufImport,
    /// Mode C.
    CpuCopy,
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct Params {
    dst: [f32; 4],
    size: [u32; 4],
    strides: [u32; 4],
    offsets: [u32; 4],
    flags: [u32; 4],
}

const SHADER: &str = r#"
struct Params {
    dst: vec4<f32>,
    size: vec4<u32>,
    strides: vec4<u32>,
    offsets: vec4<u32>,
    flags: vec4<u32>,
};
@group(0) @binding(0) var<uniform> p: Params;
@group(0) @binding(1) var<storage, read> data: array<u32>;

@vertex
fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    let uv = vec2<f32>(f32((i << 1u) & 2u), f32(i & 2u));
    return vec4<f32>(uv * 2.0 - 1.0, 0.0, 1.0);
}

fn byte_at(o: u32) -> f32 {
    let w = data[o >> 2u];
    return f32((w >> ((o & 3u) * 8u)) & 0xffu) / 255.0;
}

@fragment
fn fs(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let rel = (pos.xy - p.dst.xy) / p.dst.zw;
    let w = p.size.x;
    let h = p.size.y;
    let sx = min(u32(max(rel.x, 0.0) * f32(w)), w - 1u);
    let sy = min(u32(max(rel.y, 0.0) * f32(h)), h - 1u);
    let y = byte_at(p.offsets.x + sy * p.strides.x + sx);
    let u = byte_at(p.offsets.y + (sy / 2u) * p.strides.y + sx / 2u) - 0.5;
    let v = byte_at(p.offsets.z + (sy / 2u) * p.strides.z + sx / 2u) - 0.5;
    let yy = (y - 16.0 / 255.0) * 1.164;
    var rgb = clamp(vec3<f32>(yy + 1.793 * v, yy - 0.213 * u - 0.533 * v, yy + 2.112 * u), vec3<f32>(0.0), vec3<f32>(1.0));
    if (p.flags.x == 1u) {
        rgb = pow(rgb, vec3<f32>(2.2));
    }
    return vec4<f32>(rgb, 1.0);
}
"#;

struct Imported {
    buffer: wgpu::Buffer,
    bind_group: Option<wgpu::BindGroup>,
}

struct Current {
    key: u64,
    size: [u32; 2],
    strides: [u32; 3],
    offsets: [u32; 3],
}

#[derive(Default)]
struct Inner {
    pipeline: Option<(
        wgpu::TextureFormat,
        wgpu::RenderPipeline,
        wgpu::BindGroupLayout,
    )>,
    uniform: Option<wgpu::Buffer>,
    /// Mode C's upload buffer, and its bind group.
    upload: Option<(wgpu::Buffer, u64, wgpu::BindGroup)>,
    /// Mode B's imports, by inode.
    imports: HashMap<u64, Imported>,
    current: Option<Current>,
    /// Samples whose DMABuf a submitted frame may still read (mode B).
    held: VecDeque<gst::Sample>,
    last_seq: u64,
    failed: Option<String>,
}

pub struct VideoDraw {
    upload: Upload,
    slot: Arc<Mutex<Option<Frame>>>,
    stats: Arc<Stats>,
    wl: Option<Arc<Wl>>,
    inner: RefCell<Inner>,
}

impl VideoDraw {
    pub fn new(
        upload: Upload,
        slot: Arc<Mutex<Option<Frame>>>,
        stats: Arc<Stats>,
        wl: Option<Arc<Wl>>,
    ) -> Self {
        Self {
            upload,
            slot,
            stats,
            wl,
            inner: RefCell::new(Inner::default()),
        }
    }

    pub fn failure(&self) -> Option<String> {
        self.inner.borrow().failed.clone()
    }

    fn ensure_pipeline(inner: &mut Inner, ctx: &WgpuContext, format: wgpu::TextureFormat) {
        if inner.pipeline.as_ref().is_some_and(|(f, ..)| *f == format) {
            return;
        }
        let device = &ctx.device;
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("spike-yuv"),
            source: wgpu::ShaderSource::Wgsl(SHADER.into()),
        });
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("spike-yuv"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("spike-yuv"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("spike-yuv"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("vs"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some("fs"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        });
        inner.uniform = Some(device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("spike-yuv-params"),
            size: std::mem::size_of::<Params>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        }));
        inner.pipeline = Some((format, pipeline, layout));
        // Bind groups name the old layout.
        inner.upload = None;
        for import in inner.imports.values_mut() {
            import.bind_group = None;
        }
    }

    /// Take the newest frame, if it is new, and make its bytes readable by the shader.
    fn take_frame(&self, inner: &mut Inner, ctx: &WgpuContext) -> anyhow::Result<()> {
        let frame = {
            let mut slot = self.slot.lock();
            match slot.as_ref() {
                Some(f) if f.seq > inner.last_seq => slot.take().unwrap(),
                _ => return Ok(()),
            }
        };
        inner.last_seq = frame.seq;
        let (_, _, layout) = inner.pipeline.as_ref().unwrap();
        let layout = layout.clone();
        let uniform = inner.uniform.clone().unwrap();
        let bind = |buffer: &wgpu::Buffer| {
            ctx.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("spike-yuv"),
                layout: &layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: uniform.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: buffer.as_entire_binding(),
                    },
                ],
            })
        };
        match self.upload {
            Upload::CpuCopy => {
                let caps = frame.sample.caps().context("caps")?;
                let info = gst_video::VideoInfo::from_caps(caps).context("video info")?;
                let buffer = frame.sample.buffer().context("buffer")?;
                let (strides, offsets) = match buffer.meta::<gst_video::VideoMeta>() {
                    Some(meta) => (
                        [meta.stride()[0], meta.stride()[1], meta.stride()[2]],
                        [meta.offset()[0], meta.offset()[1], meta.offset()[2]],
                    ),
                    None => (
                        [info.stride()[0], info.stride()[1], info.stride()[2]],
                        [info.offset()[0], info.offset()[1], info.offset()[2]],
                    ),
                };
                let map = buffer.map_readable().context("map")?;
                let len = (map.len() as u64).div_ceil(4) * 4;
                if inner.upload.as_ref().is_none_or(|(_, size, _)| *size < len) {
                    let buf = ctx.device.create_buffer(&wgpu::BufferDescriptor {
                        label: Some("spike-yuv-upload"),
                        size: len,
                        usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                        mapped_at_creation: false,
                    });
                    let group = bind(&buf);
                    inner.upload = Some((buf, len, group));
                }
                let (buf, _, _) = inner.upload.as_ref().unwrap();
                if map.len() % 4 == 0 {
                    ctx.queue.write_buffer(buf, 0, map.as_slice());
                } else {
                    let mut padded = map.as_slice().to_vec();
                    padded.resize(len as usize, 0);
                    ctx.queue.write_buffer(buf, 0, &padded);
                }
                inner.current = Some(Current {
                    key: 0,
                    size: [info.width(), info.height()],
                    strides: strides.map(|s| s as u32),
                    offsets: offsets.map(|o| o as u32),
                });
            }
            Upload::DmaBufImport => {
                let dma = dma_frame(&frame.sample)?;
                if dma.planes.iter().any(|p| p.fd != dma.planes[0].fd) {
                    return Err(anyhow!(
                        "planes in separate DMABufs: not handled by the spike"
                    ));
                }
                if !inner.imports.contains_key(&dma.inode) {
                    // SAFETY: the fd is a live DMABuf of `dma.size` bytes the sample holds.
                    let buffer = unsafe { import_dmabuf(ctx, dma.planes[0].fd, dma.size)? };
                    inner.imports.insert(
                        dma.inode,
                        Imported {
                            buffer,
                            bind_group: None,
                        },
                    );
                }
                let import = inner.imports.get_mut(&dma.inode).unwrap();
                if import.bind_group.is_none() {
                    import.bind_group = Some(bind(&import.buffer));
                }
                inner.current = Some(Current {
                    key: dma.inode,
                    size: [dma.width, dma.height],
                    strides: [
                        dma.planes[0].stride,
                        dma.planes[1].stride,
                        dma.planes[2].stride,
                    ],
                    offsets: [
                        dma.planes[0].offset,
                        dma.planes[1].offset,
                        dma.planes[2].offset,
                    ],
                });
                // Keep the DMABuf out of the VA pool until frames that read it have finished: a
                // short ring is enough at one submit per refresh.
                inner.held.push_back(frame.sample.clone());
                while inner.held.len() > 4 {
                    inner.held.pop_front();
                }
            }
        }
        self.stats.mark_submitted(frame.decoded_ns);
        if let Some(wl) = &self.wl {
            wl.feedback_on_parent(frame.decoded_ns);
        }
        Ok(())
    }
}

/// Import a DMABuf as a storage `wgpu::Buffer` through the Vulkan backend.
///
/// # Safety
/// `fd` must be a DMABuf of at least `size` bytes; it is dup'ed, not consumed.
unsafe fn import_dmabuf(ctx: &WgpuContext, fd: i32, size: u64) -> anyhow::Result<wgpu::Buffer> {
    use wgpu::hal::api::Vulkan;
    let hal = unsafe { ctx.device.as_hal::<Vulkan>() }.context("GPUI's device is not Vulkan")?;
    let device = hal.raw_device();
    let instance = hal.shared_instance().raw_instance();
    let fd_ext = ash::khr::external_memory_fd::Device::new(instance, device);
    let handle = vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT;
    let mut external = vk::ExternalMemoryBufferCreateInfo::default().handle_types(handle);
    let info = vk::BufferCreateInfo::default()
        .size(size)
        .usage(vk::BufferUsageFlags::STORAGE_BUFFER | vk::BufferUsageFlags::TRANSFER_SRC)
        .sharing_mode(vk::SharingMode::EXCLUSIVE)
        .push_next(&mut external);
    let buffer = unsafe { device.create_buffer(&info, None) }.context("vkCreateBuffer")?;
    let req = unsafe { device.get_buffer_memory_requirements(buffer) };
    let mut fd_props = vk::MemoryFdPropertiesKHR::default();
    unsafe { fd_ext.get_memory_fd_properties(handle, fd, &mut fd_props) }
        .context("vkGetMemoryFdPropertiesKHR")?;
    let bits = req.memory_type_bits & fd_props.memory_type_bits;
    if bits == 0 {
        return Err(anyhow!(
            "no memory type fits both the buffer ({:#x}) and the DMABuf ({:#x})",
            req.memory_type_bits,
            fd_props.memory_type_bits
        ));
    }
    let dup = unsafe { libc::dup(fd) };
    let mut import = vk::ImportMemoryFdInfoKHR::default()
        .handle_type(handle)
        .fd(dup);
    let mut dedicated = vk::MemoryDedicatedAllocateInfo::default().buffer(buffer);
    let alloc = vk::MemoryAllocateInfo::default()
        .allocation_size(req.size.max(size))
        .memory_type_index(bits.trailing_zeros())
        .push_next(&mut import)
        .push_next(&mut dedicated);
    let memory = unsafe { device.allocate_memory(&alloc, None) }.context("vkAllocateMemory")?;
    unsafe { device.bind_buffer_memory(buffer, memory, 0) }.context("vkBindBufferMemory")?;
    let hal_buffer = unsafe { wgpu::hal::vulkan::Buffer::from_raw(buffer) };
    drop(hal);
    // The memory is leaked for the process's lifetime: the spike caches every import.
    Ok(unsafe {
        ctx.device.create_buffer_from_hal::<Vulkan>(
            hal_buffer,
            &wgpu::BufferDescriptor {
                label: Some("spike-dmabuf"),
                size,
                usage: wgpu::BufferUsages::STORAGE,
                mapped_at_creation: false,
            },
        )
    })
}

impl CustomDraw for VideoDraw {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

impl WgpuCustomDraw for VideoDraw {
    fn draw_wgpu(
        &self,
        ctx: &WgpuContext,
        encoder: &mut wgpu::CommandEncoder,
        target: &wgpu::TextureView,
        target_format: wgpu::TextureFormat,
        target_size: [u32; 2],
        bounds: Bounds<Pixels>,
        full_bounds: Bounds<Pixels>,
        _scale_factor: f32,
    ) {
        let mut inner = self.inner.borrow_mut();
        if inner.failed.is_some() {
            return;
        }
        Self::ensure_pipeline(&mut inner, ctx, target_format);
        if let Err(error) = self.take_frame(&mut inner, ctx) {
            inner.failed = Some(format!("{error:#}"));
            return;
        }
        let Some(current) = inner.current.as_ref() else {
            return;
        };
        let dst = [
            f32::from(full_bounds.origin.x),
            f32::from(full_bounds.origin.y),
            f32::from(full_bounds.size.width),
            f32::from(full_bounds.size.height),
        ];
        let params = Params {
            dst,
            size: [current.size[0], current.size[1], 0, 0],
            strides: [
                current.strides[0],
                current.strides[1],
                current.strides[2],
                0,
            ],
            offsets: [
                current.offsets[0],
                current.offsets[1],
                current.offsets[2],
                0,
            ],
            flags: [u32::from(target_format.is_srgb()), 0, 0, 0],
        };
        ctx.queue.write_buffer(
            inner.uniform.as_ref().unwrap(),
            0,
            bytemuck::bytes_of(&params),
        );
        let bind_group = match self.upload {
            Upload::CpuCopy => inner.upload.as_ref().map(|(_, _, g)| g),
            Upload::DmaBufImport => inner
                .imports
                .get(&current.key)
                .and_then(|i| i.bind_group.as_ref()),
        };
        let Some(bind_group) = bind_group else {
            return;
        };
        let x0 = f32::from(bounds.origin.x).max(0.0);
        let y0 = f32::from(bounds.origin.y).max(0.0);
        let x1 =
            (f32::from(bounds.origin.x) + f32::from(bounds.size.width)).min(target_size[0] as f32);
        let y1 =
            (f32::from(bounds.origin.y) + f32::from(bounds.size.height)).min(target_size[1] as f32);
        if x1 <= x0 || y1 <= y0 {
            return;
        }
        let (_, pipeline, _) = inner.pipeline.as_ref().unwrap();
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("spike-video"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: target,
                resolve_target: None,
                depth_slice: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Load,
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_viewport(x0, y0, x1 - x0, y1 - y0, 0.0, 1.0);
        pass.set_scissor_rect(x0 as u32, y0 as u32, (x1 - x0) as u32, (y1 - y0) as u32);
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, bind_group, &[]);
        pass.draw(0..3, 0..1);
    }
}
