//! The PyroWave decoder on Metal: one configuration's dequantisation and inverse wavelet
//! transform, from a [`FrameUpload`] into an 8-bit Y plane and an interleaved CbCr plane.
//!
//! The kernels are `decode.metal`, a port of upstream PyroWave's decoder shaders (MIT, see that
//! file and `THIRD_PARTY.md`). They are compiled from source at run time, as `metal_render`
//! compiles the presenter's.
//!
//! ## Buffers
//!
//! - `coef` (private, fp32): every band of every component, plus the LL band of each level below
//!   the last, which the previous level's synthesis writes. It persists across frames, so a
//!   block the upload marks [`BLOCK_LOST`] keeps its previous coefficients: that is
//!   `codec-pyrowave.md` §Loss concealment, at no cost.
//! - `tmp` (private): per component, the row pass's low and high rows of the current level.
//! - A ring of [`RING`] upload slots (shared): the offset table and the payload. A caller keeps
//!   at most `RING - 1` decodes in flight, so a slot is never rewritten while the GPU reads it.
//!
//! ## Output
//!
//! [`DecodeTarget`] names two textures: `R8Unorm` luma at the picture size and `RG8Unorm`
//! chroma at half of it, exactly the planes of an NV12 `CVPixelBuffer` bound through
//! `CVMetalTextureCache`, which is how the presenter's zero-copy path receives them.

use std::ffi::c_void;
use std::ptr::NonNull;

use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2_foundation::NSString;
use objc2_metal::{
    MTLBlitCommandEncoder, MTLBuffer, MTLCommandBuffer, MTLCommandBufferStatus, MTLCommandEncoder,
    MTLCommandQueue, MTLComputeCommandEncoder, MTLComputePipelineState, MTLDevice, MTLLibrary,
    MTLResourceOptions, MTLSize, MTLTexture,
};

use super::{FrameUpload, Layout, PyroWaveError, SequenceHeader, BANDS, LEVELS};

const SHADER_SOURCE: &str = include_str!("decode.metal");

/// Upload slots. With at most two decodes in flight (web #1416) a third slot is always free.
pub const RING: usize = 3;

type Device = ProtocolObject<dyn MTLDevice>;
type Buffer = Retained<ProtocolObject<dyn MTLBuffer>>;
type Pipeline = Retained<ProtocolObject<dyn MTLComputePipelineState>>;
/// A committed command buffer.
pub type CommandBuffer = Retained<ProtocolObject<dyn MTLCommandBuffer>>;

/// The planes a frame is decoded into.
pub struct DecodeTarget<'a> {
    /// `R8Unorm`, width × height.
    pub luma: &'a ProtocolObject<dyn MTLTexture>,
    /// `RG8Unorm`, width/2 × height/2: Cb in red, Cr in green.
    pub chroma: &'a ProtocolObject<dyn MTLTexture>,
}

struct Pipelines {
    dequant: Pipeline,
    rows: Pipeline,
    cols: Pipeline,
    cols_luma: Pipeline,
    cols_chroma: Pipeline,
}

fn gpu(msg: impl Into<String>) -> PyroWaveError {
    PyroWaveError::Gpu(msg.into())
}

impl Pipelines {
    fn new(device: &Device) -> Result<Self, PyroWaveError> {
        let library = device
            .newLibraryWithSource_options_error(&NSString::from_str(SHADER_SOURCE), None)
            .map_err(|e| gpu(format!("PyroWave shader compile failed: {e:?}")))?;
        let make = |name: &str| -> Result<Pipeline, PyroWaveError> {
            let f = library
                .newFunctionWithName(&NSString::from_str(name))
                .ok_or_else(|| gpu(format!("PyroWave kernel {name} missing")))?;
            device
                .newComputePipelineStateWithFunction_error(&f)
                .map_err(|e| gpu(format!("PyroWave pipeline {name}: {e:?}")))
        };
        let dequant = make("pw_dequant")?;
        // The dequantiser's scans assume whole SIMD groups of at least 16 lanes that divide
        // its 128 lanes.
        let width = dequant.threadExecutionWidth();
        if width < 16 || 128 % width != 0 || dequant.maxTotalThreadsPerThreadgroup() < 128 {
            return Err(PyroWaveError::Unsupported(format!(
                "SIMD width {width} is not a divisor of 128 of at least 16"
            )));
        }
        Ok(Pipelines {
            dequant,
            rows: make("pw_idwt_rows")?,
            cols: make("pw_idwt_cols")?,
            cols_luma: make("pw_idwt_cols_luma")?,
            cols_chroma: make("pw_idwt_cols_chroma")?,
        })
    }
}

struct Slot {
    offsets: Buffer,
    payload: Buffer,
    payload_words: usize,
}

/// One PyroWave configuration's decoder on one Metal device.
pub struct MetalDecoder {
    device: Retained<Device>,
    queue: Retained<ProtocolObject<dyn MTLCommandQueue>>,
    pipelines: Pipelines,
    header: SequenceHeader,
    layout: Layout,
    coef: Buffer,
    tmp: Buffer,
    block_info: Buffer,
    bands: Buffer,
    /// Pass parameters per input level, `decode.metal`'s `p[]`.
    params: [[u32; 26]; LEVELS],
    ring: Vec<Slot>,
    next_slot: usize,
}

/// Timing of one decode, from the command buffer's own GPU timestamps.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GpuTiming {
    pub gpu_ms: f64,
}

fn new_buffer(device: &Device, bytes: usize, shared: bool) -> Result<Buffer, PyroWaveError> {
    let options = if shared {
        MTLResourceOptions::StorageModeShared
    } else {
        MTLResourceOptions::StorageModePrivate
    };
    device
        .newBufferWithLength_options(bytes.max(16), options)
        .ok_or_else(|| gpu(format!("cannot allocate a {bytes}-byte buffer")))
}

/// Fills a buffer with zeros on the GPU and waits: once per configuration, so the wait is fine.
fn clear_buffer(
    queue: &ProtocolObject<dyn MTLCommandQueue>,
    buffer: &ProtocolObject<dyn MTLBuffer>,
) -> Result<(), PyroWaveError> {
    let cmd = queue
        .commandBuffer()
        .ok_or_else(|| gpu("no command buffer"))?;
    let blit = cmd
        .blitCommandEncoder()
        .ok_or_else(|| gpu("no blit encoder"))?;
    blit.fillBuffer_range_value(
        buffer,
        objc2_foundation::NSRange::new(0, buffer.length()),
        0,
    );
    blit.endEncoding();
    cmd.commit();
    cmd.waitUntilCompleted();
    finished(&cmd).map(|_| ())
}

fn write_u32s(buffer: &ProtocolObject<dyn MTLBuffer>, words: &[u32]) {
    let dst = buffer.contents().cast::<u32>();
    assert!(buffer.length() >= std::mem::size_of_val(words));
    // SAFETY: a shared buffer at least `words.len()` u32s long, not in use by the GPU (the ring
    // rule in the module docs); the source is a live slice that does not overlap it.
    unsafe { std::ptr::copy_nonoverlapping(words.as_ptr(), dst.as_ptr(), words.len()) };
}

impl MetalDecoder {
    /// Builds the pipelines and buffers for `header`'s configuration. `max_pixels` is the
    /// negotiated stream's pixel count: a header asking for more is refused, so a hostile
    /// `hello_ack` cannot make the client allocate for 16K.
    pub fn new(
        device: &Retained<Device>,
        header: SequenceHeader,
        max_pixels: u64,
    ) -> Result<Self, PyroWaveError> {
        if u64::from(header.width) * u64::from(header.height) > max_pixels {
            return Err(PyroWaveError::Unsupported(format!(
                "{}x{} is larger than the negotiated stream",
                header.width, header.height
            )));
        }
        let layout = Layout::new(header.width, header.height)?;
        let pipelines = Pipelines::new(device)?;
        let queue = device
            .newCommandQueue()
            .ok_or_else(|| gpu("cannot create a command queue"))?;

        // Coefficient storage: each sent band, then each level's synthesised LL.
        let mut at = 0u32;
        let mut band_off = [[[u32::MAX; BANDS]; LEVELS]; 3];
        let mut band_table = Vec::with_capacity(layout.bands.len() * 4);
        for b in &layout.bands {
            band_off[b.component][b.level][b.band] = at;
            band_table.extend([at, b.width, b.height, 0]);
            at += b.width * b.height;
        }
        for (c, levels) in band_off.iter_mut().enumerate() {
            let lowest = if c == 0 { 0 } else { 1 };
            for (level, bands) in levels.iter_mut().enumerate().take(LEVELS - 1).skip(lowest) {
                bands[0] = at;
                at +=
                    (layout.aligned_width >> (level + 1)) * (layout.aligned_height >> (level + 1));
            }
        }
        let coef_words = at as usize;

        // Row-pass scratch: luma's largest level is 0, chroma's is 1.
        let (aw, ah) = (layout.aligned_width, layout.aligned_height);
        let luma_rows = aw * (ah / 2);
        let chroma_rows = (aw / 2) * (ah / 4);
        let tmp_lo = [0, 2 * luma_rows, 2 * luma_rows + 2 * chroma_rows];
        let tmp_hi = [
            luma_rows,
            2 * luma_rows + chroma_rows,
            2 * luma_rows + 3 * chroma_rows,
        ];
        let tmp_words = (2 * luma_rows + 4 * chroma_rows) as usize;

        let mut params = [[0u32; 26]; LEVELS];
        for (level, p) in params.iter_mut().enumerate() {
            p[0] = aw >> (level + 1);
            p[1] = ah >> (level + 1);
            for c in 0..3 {
                for b in 0..BANDS {
                    p[2 + c * 4 + b] = band_off[c][level][b];
                }
                p[14 + c] = tmp_lo[c];
                p[17 + c] = tmp_hi[c];
                p[20 + c] = if level > 0 {
                    band_off[c][level - 1][0]
                } else {
                    u32::MAX
                };
            }
            p[23] = header.width;
            p[24] = header.height;
        }

        let mut info = Vec::with_capacity(layout.total_blocks as usize);
        for (i, b) in layout.bands.iter().enumerate() {
            for y in 0..b.blocks_y {
                for x in 0..b.blocks_x {
                    info.push(((i as u32) << 24) | (y << 12) | x);
                }
            }
        }
        let block_info = new_buffer(device, info.len() * 4, true)?;
        write_u32s(&block_info, &info);
        let bands = new_buffer(device, band_table.len() * 4, true)?;
        write_u32s(&bands, &band_table);

        // `coef` persists across frames for concealment, so a block lost before any frame
        // arrived must read zero, not whatever the allocation held.
        let coef = new_buffer(device, coef_words * 4, false)?;
        clear_buffer(&queue, &coef)?;

        Ok(MetalDecoder {
            device: device.clone(),
            queue,
            pipelines,
            header,
            layout,
            coef,
            tmp: new_buffer(device, tmp_words * 4, false)?,
            block_info,
            bands,
            params,
            ring: Vec::new(),
            next_slot: 0,
        })
    }

    pub fn header(&self) -> &SequenceHeader {
        &self.header
    }

    pub fn layout(&self) -> &Layout {
        &self.layout
    }

    fn slot(&mut self, payload_words: usize) -> Result<usize, PyroWaveError> {
        let n = self.layout.total_blocks as usize;
        if self.ring.len() < RING {
            self.ring.push(Slot {
                offsets: new_buffer(&self.device, n * 4, true)?,
                payload: new_buffer(&self.device, payload_words * 4, true)?,
                payload_words,
            });
            return Ok(self.ring.len() - 1);
        }
        let i = self.next_slot;
        self.next_slot = (self.next_slot + 1) % RING;
        if self.ring[i].payload_words < payload_words {
            // Grow with headroom so a stream near its budget does not reallocate every frame.
            let words = payload_words + payload_words / 4;
            self.ring[i].payload = new_buffer(&self.device, words * 4, true)?;
            self.ring[i].payload_words = words;
        }
        Ok(i)
    }

    /// Encodes one frame's decode into `target`. Returns the command buffer uncommitted: the
    /// caller adds a completion handler, then commits. At most `RING - 1` may be in flight.
    pub fn encode(
        &mut self,
        upload: &FrameUpload,
        target: &DecodeTarget<'_>,
    ) -> Result<CommandBuffer, PyroWaveError> {
        let n = self.layout.total_blocks as usize;
        if upload.offsets.len() != n {
            return Err(PyroWaveError::BadFrame(
                "an upload for another configuration".into(),
            ));
        }
        let (w, h) = (self.header.width as usize, self.header.height as usize);
        // A plane may be larger than the picture (a padded surface); the passes crop to it.
        if target.luma.width() < w
            || target.luma.height() < h
            || target.chroma.width() < w / 2
            || target.chroma.height() < h / 2
        {
            return Err(PyroWaveError::BadFrame(
                "the target planes are smaller than the picture".into(),
            ));
        }
        let s = self.slot(upload.payload.len())?;
        write_u32s(&self.ring[s].offsets, &upload.offsets);
        write_u32s(&self.ring[s].payload, &upload.payload);

        let cmd = self
            .queue
            .commandBuffer()
            .ok_or_else(|| gpu("no command buffer"))?;
        let enc = cmd
            .computeCommandEncoder()
            .ok_or_else(|| gpu("no compute encoder"))?;
        let p = &self.pipelines;
        let size = |width: usize, height: usize, depth: usize| MTLSize {
            width,
            height,
            depth,
        };

        // SAFETY (every encoder call below): the buffers and textures are live for the command
        // buffer (Metal retains them), indices match `decode.metal`'s bindings, and `setBytes`
        // reads a live `[u32; 26]` for the given length.
        unsafe {
            enc.setComputePipelineState(&p.dequant);
            enc.setBuffer_offset_atIndex(Some(&self.ring[s].offsets), 0, 0);
            enc.setBuffer_offset_atIndex(Some(&self.ring[s].payload), 0, 1);
            enc.setBuffer_offset_atIndex(Some(&self.block_info), 0, 2);
            enc.setBuffer_offset_atIndex(Some(&self.bands), 0, 3);
            enc.setBuffer_offset_atIndex(Some(&self.coef), 0, 4);
        }
        enc.dispatchThreadgroups_threadsPerThreadgroup(size(n, 1, 1), size(128, 1, 1));

        for level in (0..LEVELS).rev() {
            let (bw, bh) = (
                self.params[level][0] as usize,
                self.params[level][1] as usize,
            );
            let comps = if level == 0 { 1 } else { 3 };
            let tg = size(16, 8, 1);
            self.set_params(&enc, level, 0);
            unsafe {
                enc.setComputePipelineState(&p.rows);
                enc.setBuffer_offset_atIndex(Some(&self.coef), 0, 1);
                enc.setBuffer_offset_atIndex(Some(&self.tmp), 0, 2);
            }
            enc.dispatchThreads_threadsPerThreadgroup(size(bw, bh, 2 * comps), tg);

            unsafe {
                enc.setBuffer_offset_atIndex(Some(&self.tmp), 0, 1);
            }
            match level {
                0 => unsafe {
                    enc.setComputePipelineState(&p.cols_luma);
                    enc.setTexture_atIndex(Some(target.luma), 0);
                    enc.dispatchThreads_threadsPerThreadgroup(size(2 * bw, bh, 1), tg);
                },
                1 => unsafe {
                    enc.setComputePipelineState(&p.cols);
                    enc.setBuffer_offset_atIndex(Some(&self.coef), 0, 2);
                    enc.dispatchThreads_threadsPerThreadgroup(size(2 * bw, bh, 1), tg);
                    enc.setComputePipelineState(&p.cols_chroma);
                    enc.setTexture_atIndex(Some(target.chroma), 0);
                    enc.dispatchThreads_threadsPerThreadgroup(size(2 * bw, bh, 1), tg);
                },
                _ => unsafe {
                    enc.setComputePipelineState(&p.cols);
                    enc.setBuffer_offset_atIndex(Some(&self.coef), 0, 2);
                    enc.dispatchThreads_threadsPerThreadgroup(size(2 * bw, bh, 3), tg);
                },
            }
        }
        enc.endEncoding();
        Ok(cmd)
    }

    fn set_params(
        &self,
        enc: &ProtocolObject<dyn MTLComputeCommandEncoder>,
        level: usize,
        base: u32,
    ) {
        let mut p = self.params[level];
        p[25] = base;
        let ptr = NonNull::from(&p).cast::<c_void>();
        // SAFETY: `p` outlives the call; Metal copies the bytes at encode time.
        unsafe { enc.setBytes_length_atIndex(ptr, std::mem::size_of_val(&p), 0) };
    }

    /// Decodes and waits. For tests and the bench; the player uses [`Self::encode`].
    pub fn decode_blocking(
        &mut self,
        upload: &FrameUpload,
        target: &DecodeTarget<'_>,
    ) -> Result<GpuTiming, PyroWaveError> {
        let cmd = self.encode(upload, target)?;
        cmd.commit();
        cmd.waitUntilCompleted();
        finished(&cmd)
    }
}

/// Whether the decoder's pipelines build on this machine's default GPU. Probed once per
/// process: the answer decides `hello.pyrowave` and the capability claims.
pub fn decoder_available() -> bool {
    static READY: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *READY.get_or_init(|| {
        let Some(device) = objc2_metal::MTLCreateSystemDefaultDevice() else {
            return false;
        };
        match Pipelines::new(&device) {
            Ok(_) => true,
            Err(e) => {
                crate::log_line!("photon-pyrowave: decoder unavailable on this GPU: {e}");
                false
            }
        }
    })
}

/// The outcome of a completed command buffer: its GPU time, or why it failed.
pub fn finished(cmd: &ProtocolObject<dyn MTLCommandBuffer>) -> Result<GpuTiming, PyroWaveError> {
    if cmd.status() != MTLCommandBufferStatus::Completed {
        return Err(gpu(format!("decode failed: {:?}", cmd.error())));
    }
    Ok(GpuTiming {
        gpu_ms: (cmd.GPUEndTime() - cmd.GPUStartTime()) * 1000.0,
    })
}

#[cfg(test)]
mod tests {
    use super::super::{fixtures, parse_pwv1, psnr, UploadBuilder, BLOCK_LOST, BLOCK_ZERO};
    use super::*;
    use objc2_metal::{
        MTLOrigin, MTLPixelFormat, MTLRegion, MTLStorageMode, MTLTextureDescriptor, MTLTextureUsage,
    };

    type Texture = Retained<ProtocolObject<dyn MTLTexture>>;

    fn device() -> Retained<Device> {
        objc2_metal::MTLCreateSystemDefaultDevice().expect("a Metal device")
    }

    fn texture(device: &Device, format: MTLPixelFormat, w: usize, h: usize) -> Texture {
        // SAFETY: a plain 2D descriptor with valid dimensions.
        let desc = unsafe {
            MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(
                format, w, h, false,
            )
        };
        desc.setStorageMode(MTLStorageMode::Shared);
        desc.setUsage(MTLTextureUsage::ShaderWrite | MTLTextureUsage::ShaderRead);
        device.newTextureWithDescriptor(&desc).unwrap()
    }

    fn read(tex: &ProtocolObject<dyn MTLTexture>, bytes_per_pixel: usize) -> Vec<u8> {
        let (w, h) = (tex.width(), tex.height());
        let mut out = vec![0u8; w * h * bytes_per_pixel];
        let region = MTLRegion {
            origin: MTLOrigin { x: 0, y: 0, z: 0 },
            size: MTLSize {
                width: w,
                height: h,
                depth: 1,
            },
        };
        // SAFETY: `out` holds exactly the region at the given row pitch.
        unsafe {
            tex.getBytes_bytesPerRow_fromRegion_mipmapLevel(
                NonNull::new(out.as_mut_ptr().cast()).unwrap(),
                w * bytes_per_pixel,
                region,
                0,
            )
        };
        out
    }

    struct Planes {
        luma: Texture,
        chroma: Texture,
    }

    impl Planes {
        fn new(device: &Device, w: u32, h: u32) -> Self {
            let (w, h) = (w as usize, h as usize);
            Planes {
                luma: texture(device, MTLPixelFormat::R8Unorm, w, h),
                chroma: texture(device, MTLPixelFormat::RG8Unorm, w / 2, h / 2),
            }
        }
        fn target(&self) -> DecodeTarget<'_> {
            DecodeTarget {
                luma: &self.luma,
                chroma: &self.chroma,
            }
        }
        /// Y, Cb, Cr as separate planes (I420 order).
        fn i420(&self) -> [Vec<u8>; 3] {
            let y = read(&self.luma, 1);
            let cbcr = read(&self.chroma, 2);
            let cb = cbcr.iter().step_by(2).copied().collect();
            let cr = cbcr.iter().skip(1).step_by(2).copied().collect();
            [y, cb, cr]
        }
    }

    fn upload_of(layout: &Layout, frame: &[u8]) -> FrameUpload {
        let mut b = UploadBuilder::new(layout);
        b.push_packets(frame).unwrap();
        b.finish(None).unwrap()
    }

    /// The golden bars (`docs/spec/photon-pyrowave-webtransport.md` §6): against the reference
    /// decode, the manifest's decoder bar; against the source, the reference decode's own PSNR
    /// less 0.5 dB, capped at 60 dB.
    #[test]
    #[allow(clippy::print_stderr)] // the per-plane numbers are the evidence; `--nocapture` shows them
    fn every_fixture_meets_the_golden_bars() {
        let device = device();
        let manifest = fixtures::manifest();
        let bar = &manifest["decoder_bar"];
        let min_ref = bar["min_psnr_db"].as_f64().unwrap();
        let max_err = bar["max_abs_err"].as_u64().unwrap() as u8;
        for f in manifest["fixtures"].as_array().unwrap() {
            let name = f["name"].as_str().unwrap();
            let file = fixtures::read(f["pwv1"]["file"].as_str().unwrap());
            let (header, frames) = parse_pwv1(&file).unwrap();
            let mut dec = MetalDecoder::new(&device, header, u64::MAX).unwrap();
            let planes = Planes::new(&device, header.width, header.height);
            let up = upload_of(dec.layout(), frames[0]);
            dec.decode_blocking(&up, &planes.target()).unwrap();
            let got = planes.i420();
            let (w, h) = (header.width as usize, header.height as usize);
            let reference = fixtures::read(f["ref"]["file"].as_str().unwrap());
            let source = fixtures::read(f["src"].as_str().unwrap());
            let rp = fixtures::planes(&reference, w, h);
            let sp = fixtures::planes(&source, w, h);
            for (i, plane) in ["y", "cb", "cr"].iter().enumerate() {
                let (db, max) = psnr(&got[i], rp[i]);
                eprintln!("pyrowave-golden {name} {plane}: vs ref {db:.2} dB max {max}");
                assert!(
                    db >= min_ref,
                    "{name} {plane}: {db:.2} dB vs the reference decode"
                );
                assert!(
                    max <= max_err,
                    "{name} {plane}: max error {max} vs the reference"
                );
                let (src_db, _) = psnr(&got[i], sp[i]);
                let recorded = f["psnr_ref_vs_src_db"][plane].as_f64().unwrap().min(60.0);
                assert!(
                    src_db >= recorded - 0.5,
                    "{name} {plane}: {src_db:.2} dB vs source, reference had {recorded:.2}"
                );
            }
        }
    }

    #[test]
    fn a_lost_block_keeps_the_previous_frames_coefficients_and_a_zero_block_is_zero() {
        let device = device();
        let file = fixtures::read("detail_320x192_hi.pwv1");
        let (header, frames) = parse_pwv1(&file).unwrap();
        let mut dec = MetalDecoder::new(&device, header, u64::MAX).unwrap();
        let planes = Planes::new(&device, header.width, header.height);
        let full = upload_of(dec.layout(), frames[0]);
        dec.decode_blocking(&full, &planes.target()).unwrap();
        let first = planes.i420();

        // Every index lost: the frame is concealed entirely from the last one.
        let n = full.offsets.len();
        let lost = FrameUpload {
            offsets: vec![BLOCK_LOST; n],
            payload: vec![0; super::super::PAYLOAD_PAD_WORDS],
            received: 0,
            zero: 0,
            lost: n as u32,
        };
        dec.decode_blocking(&lost, &planes.target()).unwrap();
        assert_eq!(
            planes.i420(),
            first,
            "concealment must reproduce the previous frame"
        );

        // Every index zero: mid-grey everywhere (DC shift of 0.5).
        let zero = FrameUpload {
            offsets: vec![BLOCK_ZERO; n],
            ..lost
        };
        dec.decode_blocking(&zero, &planes.target()).unwrap();
        for plane in planes.i420() {
            assert!(
                plane.iter().all(|&v| v == 128 || v == 127),
                "zero blocks decode to grey"
            );
        }
    }

    /// An NV12 surface pads each row and may sit next to other memory, so the chroma pass must
    /// crop to the CbCr plane's own size. The target here is the whole padded surface, a linear
    /// texture over a buffer filled with a sentinel; outside the picture's CbCr rectangle the
    /// decode must leave every byte.
    #[test]
    fn the_chroma_pass_writes_only_inside_the_cbcr_plane() {
        const SENTINEL: u8 = 0xa5;
        const ROW: usize = 256;
        let device = device();
        let file = fixtures::read("detail_200x114_hi.pwv1");
        let (header, frames) = parse_pwv1(&file).unwrap();
        let mut dec = MetalDecoder::new(&device, header, u64::MAX).unwrap();
        let (cw, ch) = (header.width as usize / 2, header.height as usize / 2);
        // Room below for a crop against the full picture height, plus the aligned tail.
        let rows = header.height as usize + 64;
        let buffer = new_buffer(&device, ROW * rows, true).unwrap();
        // SAFETY: a shared buffer of `ROW * rows` bytes, not yet used by the GPU.
        unsafe {
            std::ptr::write_bytes(
                buffer.contents().as_ptr().cast::<u8>(),
                SENTINEL,
                ROW * rows,
            )
        };
        // SAFETY: a plain 2D descriptor with valid dimensions.
        let desc = unsafe {
            MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(
                MTLPixelFormat::RG8Unorm,
                ROW / 2,
                rows,
                false,
            )
        };
        desc.setStorageMode(MTLStorageMode::Shared);
        desc.setUsage(MTLTextureUsage::ShaderWrite | MTLTextureUsage::ShaderRead);
        // The descriptor covers the buffer exactly at a 256-byte row pitch from offset 0.
        let chroma = buffer
            .newTextureWithDescriptor_offset_bytesPerRow(&desc, 0, ROW)
            .expect("a buffer-backed chroma texture");
        let luma = texture(&device, MTLPixelFormat::R8Unorm, 2 * cw, 2 * ch);
        let up = upload_of(dec.layout(), frames[0]);
        let target = DecodeTarget {
            luma: &luma,
            chroma: &chroma,
        };
        dec.decode_blocking(&up, &target).unwrap();

        // SAFETY: the decode has completed; the buffer is `ROW * rows` bytes.
        let bytes = unsafe {
            std::slice::from_raw_parts(buffer.contents().as_ptr().cast::<u8>(), ROW * rows)
        };
        let mut wrote_inside = false;
        for (y, row) in bytes.chunks(ROW).enumerate() {
            for (x, &b) in row.iter().enumerate() {
                if y < ch && x < cw * 2 {
                    wrote_inside |= b != SENTINEL;
                } else {
                    assert_eq!(
                        b, SENTINEL,
                        "the chroma pass wrote padding at row {y} byte {x}"
                    );
                }
            }
        }
        assert!(wrote_inside, "the chroma pass wrote the plane");
    }

    #[test]
    fn a_header_larger_than_the_stream_is_refused() {
        let device = device();
        let header =
            SequenceHeader::from_words((1u32 << 31) | (3840 - 1) | ((2160 - 1) << 14), 1 << 30)
                .unwrap();
        assert!(matches!(
            MetalDecoder::new(&device, header, 1920 * 1080),
            Err(PyroWaveError::Unsupported(_))
        ));
    }

    /// A frame at `w`×`h` with every block index filled from `template`'s blocks, re-indexed.
    /// The bitstream is valid and every block does real work; the picture is meaningless.
    fn synthetic_frame(layout: &Layout, template: &[u8]) -> Vec<u8> {
        let mut blocks: Vec<&[u8]> = Vec::new();
        let mut at = 8; // past the SOF
        while at < template.len() {
            let w0 = u32::from_le_bytes(template[at..at + 4].try_into().unwrap());
            let words = ((w0 >> 16) & 0xfff) as usize;
            blocks.push(&template[at..at + words * 4]);
            at += words * 4;
        }
        let mut out = Vec::new();
        for i in 0..layout.total_blocks {
            let mut b = blocks[i as usize % blocks.len()].to_vec();
            let w1 = u32::from_le_bytes(b[4..8].try_into().unwrap());
            b[4..8].copy_from_slice(&((w1 & 0xff) | (i << 8)).to_le_bytes());
            out.extend(b);
        }
        out
    }

    /// `cargo test … pyrowave_bench -- --ignored --nocapture`. GPU time per frame, median and
    /// p99 over 300 frames, at 1080p and 4K, from re-indexed fixture blocks.
    #[test]
    #[ignore = "benchmark; run on demand"]
    #[allow(clippy::print_stdout)] // the bench's result is its printed line
    fn pyrowave_bench() {
        let device = device();
        let mut report = Vec::new();
        for (template_name, label) in [
            ("detail_320x192_xhi.pwv1", "worst (every block, xhi blocks)"),
            ("detail_320x192_hi.pwv1", "every block, hi blocks"),
        ] {
            let file = fixtures::read(template_name);
            let (_, frames) = parse_pwv1(&file).unwrap();
            for (w, h) in [(1920u32, 1080u32), (3840, 2160)] {
                let header =
                    SequenceHeader::from_words((1u32 << 31) | (w - 1) | ((h - 1) << 14), 1 << 30)
                        .unwrap();
                let mut dec = MetalDecoder::new(&device, header, u64::MAX).unwrap();
                let planes = Planes::new(&device, w, h);
                let frame = synthetic_frame(dec.layout(), frames[0]);
                let up = upload_of(dec.layout(), &frame);
                for _ in 0..20 {
                    dec.decode_blocking(&up, &planes.target()).unwrap();
                }
                let mut times: Vec<f64> = (0..300)
                    .map(|_| dec.decode_blocking(&up, &planes.target()).unwrap().gpu_ms)
                    .collect();
                times.sort_by(|a, b| a.partial_cmp(b).unwrap());
                let (median, p99) = (times[150], times[296]);
                let mbit = frame.len() as f64 * 8.0 * 60.0 / 1e6;
                let line = format!(
                    "{w}x{h} {label}: {} blocks, {} KiB/frame ({mbit:.0} Mbit/s at 60 fps): \
                     median {median:.3} ms, p99 {p99:.3} ms",
                    up.received,
                    frame.len() / 1024
                );
                println!("pyrowave-bench {line}");
                report.push(line);
            }
        }
        let name = device.name().to_string();
        let out = PathBufExt::build_dir().join("pyrowave-bench.txt");
        std::fs::create_dir_all(out.parent().unwrap()).unwrap();
        std::fs::write(&out, format!("device: {name}\n{}\n", report.join("\n"))).unwrap();
    }

    struct PathBufExt;
    impl PathBufExt {
        /// The worktree's `build/` (gitignored).
        fn build_dir() -> std::path::PathBuf {
            std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../build")
        }
    }
}
