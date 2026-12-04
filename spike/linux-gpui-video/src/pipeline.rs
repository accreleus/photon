//! The decode pipeline every mode shares: `filesrc ! qtdemux ! h264parse ! identity sync=true !
//! vah264dec`, then a mode-specific tail into an unclocked appsink. The clock sits *before* the
//! decoder, so compressed frames arrive at the stream's own rate as a live session's do and every
//! decoded frame is presented on arrival (as core's Apple tail does): decode-out is then the
//! moment a live frame becomes presentable, and nothing waits on a sink clock.

use std::sync::Arc;

use anyhow::{anyhow, Context as _};
use gst::prelude::*;

use crate::stats::Stats;

/// What the appsink receives.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tail {
    /// The decoder's own surfaces as DMABuf (NV12, Intel Y-tiled): mode A.
    DecoderDmaBuf,
    /// VPP-converted, scaled, linear I420 as DMABuf: mode B.
    LinearI420DmaBuf { width: u32, height: u32 },
    /// VPP-converted, scaled I420 downloaded to system memory: mode C.
    SystemI420 { width: u32, height: u32 },
}

pub fn build(
    clip: &std::path::Path,
    tail: Tail,
    stats: Arc<Stats>,
    on_sample: impl Fn(gst::Sample, u64) + Send + Sync + 'static,
) -> anyhow::Result<gst::Pipeline> {
    let tail_desc = match tail {
        Tail::DecoderDmaBuf => "video/x-raw(memory:DMABuf),format=DMA_DRM".to_string(),
        Tail::LinearI420DmaBuf { width, height } => format!(
            "vapostproc ! video/x-raw(memory:DMABuf),format=DMA_DRM,drm-format=YU12,\
             width={width},height={height},pixel-aspect-ratio=1/1"
        ),
        Tail::SystemI420 { width, height } => format!(
            "vapostproc ! video/x-raw,format=I420,width={width},height={height},\
             pixel-aspect-ratio=1/1"
        ),
    };
    let desc = format!(
        "filesrc location=\"{}\" ! qtdemux ! h264parse ! identity sync=true ! vah264dec name=dec ! {tail_desc} ! \
         appsink name=sink sync=false max-buffers=2 drop=true",
        clip.display()
    );
    let pipeline = gst::parse::launch(&desc)
        .with_context(|| format!("parse {desc}"))?
        .downcast::<gst::Pipeline>()
        .map_err(|_| anyhow!("not a pipeline"))?;

    // Decode-out time, by PTS: where every latency figure starts.
    let dec = pipeline.by_name("dec").context("no decoder")?;
    let probe_stats = stats.clone();
    dec.static_pad("src").context("decoder src pad")?.add_probe(
        gst::PadProbeType::BUFFER,
        move |_, info| {
            if let Some(buffer) = info.buffer() {
                if let Some(pts) = buffer.pts() {
                    probe_stats.mark_decoded(pts.nseconds());
                }
            }
            gst::PadProbeReturn::Ok
        },
    );

    let sink = pipeline
        .by_name("sink")
        .context("no appsink")?
        .downcast::<gst_app::AppSink>()
        .map_err(|_| anyhow!("not an appsink"))?;

    // DMABuf caps need the consumer to read strides and offsets from `GstVideoMeta`: say so in the
    // allocation query, or the VA elements refuse to negotiate.
    sink.static_pad("sink").context("appsink pad")?.add_probe(
        gst::PadProbeType::QUERY_DOWNSTREAM,
        |_, info| {
            if let Some(gst::QueryViewMut::Allocation(q)) = info.query_mut().map(|q| q.view_mut()) {
                q.add_allocation_meta::<gst_video::VideoMeta>(None);
            }
            gst::PadProbeReturn::Ok
        },
    );

    let sample_stats = stats;
    sink.set_callbacks(
        gst_app::AppSinkCallbacks::builder()
            .new_sample(move |sink| {
                let sample = sink.pull_sample().map_err(|_| gst::FlowError::Eos)?;
                let decoded_ns = sample
                    .buffer()
                    .and_then(|b| b.pts())
                    .and_then(|pts| sample_stats.decoded_time(pts.nseconds()))
                    .unwrap_or_else(crate::stats::now_ns);
                on_sample(sample, decoded_ns);
                Ok(gst::FlowSuccess::Ok)
            })
            .build(),
    );
    Ok(pipeline)
}

/// One plane of a DMABuf frame.
#[derive(Clone, Copy, Debug)]
pub struct DmaPlane {
    pub fd: i32,
    pub offset: u32,
    pub stride: u32,
}

/// The DMABuf planes, format and modifier of a sample (single-fd or one fd per plane).
pub struct DmaFrame {
    pub width: u32,
    pub height: u32,
    pub fourcc: u32,
    pub modifier: u64,
    pub planes: Vec<DmaPlane>,
    /// `st_ino` of the first plane's fd: stable for a pooled buffer, so imports can be cached.
    pub inode: u64,
    /// The fd's total size (`lseek` to the end).
    pub size: u64,
}

pub fn dma_frame(sample: &gst::Sample) -> anyhow::Result<DmaFrame> {
    let caps = sample.caps().context("sample without caps")?;
    let info = gst_video::VideoInfoDmaDrm::from_caps(caps).context("not DMA_DRM caps")?;
    let buffer = sample.buffer().context("sample without buffer")?;
    let meta = buffer
        .meta::<gst_video::VideoMeta>()
        .context("no GstVideoMeta")?;
    let n_planes = meta.n_planes() as usize;
    let mut planes = Vec::with_capacity(n_planes);
    for i in 0..n_planes {
        let offset = meta.offset()[i];
        let (mem_idx, skip) = buffer
            .find_memory(offset..offset + 1)
            .context("plane outside the buffer")?;
        let mem = buffer.peek_memory(mem_idx.start);
        let dmabuf = mem
            .downcast_memory_ref::<gst_allocators::DmaBufMemory>()
            .context("not a DMABuf memory")?;
        planes.push(DmaPlane {
            fd: dmabuf.fd(),
            offset: (skip + mem.offset()) as u32,
            stride: meta.stride()[i] as u32,
        });
    }
    let fd = planes[0].fd;
    // SAFETY: fstat/lseek on an fd the buffer keeps open; lseek on a dmabuf does not move any
    // shared state that matters (dmabufs have no file position semantics for mapping).
    let (inode, size) = unsafe {
        let mut st: libc::stat = std::mem::zeroed();
        libc::fstat(fd, &mut st);
        let size = libc::lseek(fd, 0, libc::SEEK_END);
        libc::lseek(fd, 0, libc::SEEK_SET);
        (st.st_ino, size.max(0) as u64)
    };
    Ok(DmaFrame {
        width: info.width(),
        height: info.height(),
        fourcc: info.fourcc(),
        modifier: info.modifier(),
        planes,
        inode,
        size,
    })
}
