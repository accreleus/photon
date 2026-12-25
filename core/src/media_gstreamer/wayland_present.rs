//! The Linux GPUI shell's present tail: the decoder's own dmabufs on the shell's Wayland
//! subsurface, through `zwp_linux_dmabuf_v1` (`docs/spec/linux-video-spike.md`, path A).
//!
//! The shell hands the engine a [`WaylandSurfaceTarget`]: its window's `wl_display*` and a
//! subsurface `wl_surface*` it placed below GPUI's surface, sized to the session's video region
//! and filled black (the letterbox). This module opens **its own** wayland-client handle on that
//! display (`Backend::from_foreign_display`, with its own event queue) and creates one more
//! surface, the picture: a desynchronised subsurface of the shell's, input-transparent, scaled by
//! `wp_viewport` into the box the frame fits in the shell's region (the room the HUD leaves).
//!
//! Each decoded sample is presented on arrival, on GStreamer's streaming thread, as the Apple
//! tail does: its dmabuf planes become a `wl_buffer` (one per pooled decoder surface, cached by
//! inode, so the compositor imports each surface once), attached with full damage and a
//! `wp_presentation` feedback, committed and flushed. The sample is held until the compositor
//! sends `wl_buffer.release`, so the decoder never writes into a surface still on screen. Zero
//! full-frame CPU copies: no pixel is touched here.
//!
//! **Events.** The queue is dispatched at each present (releases and presentation feedback for
//! the frames before it); GPUI's own event loop reads the socket. Feedback goes to
//! [`PresentHooks`]: the engine's scanout series and latency instrument, or the local player's
//! stats.
//!
//! **Formats.** At connect the compositor's dmabuf formats are read (`zwp_linux_dmabuf_v1` v4
//! default feedback, or v3's modifier events). The first frame of each format is checked against
//! them, and a format the compositor did not advertise fails the session loudly
//! ([`PresentError::Unsupported`], naming the fourcc and modifier and what the compositor takes).
//! There is no silent fallback, and never software decode.
//!
//! **Lifecycle.** Every request (including dispatch, which locks the display) is made holding the
//! target's gate, and only while it is live: the shell retires it before it destroys its surface,
//! so a commit to a destroyed surface (fatal to the whole connection, UI included) cannot happen.
//! A presenter dropped after its target was retired never touches the display again: its
//! connection is leaked, not torn down, because the display may already be gone.

use std::collections::HashMap;
use std::os::fd::{AsRawFd, BorrowedFd};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use gst::prelude::*;
use wayland_backend::client::{Backend, ObjectId};
use wayland_client::globals::{registry_queue_init, GlobalListContents};
use wayland_client::protocol::{
    wl_buffer::{self, WlBuffer},
    wl_compositor::WlCompositor,
    wl_region::WlRegion,
    wl_registry::WlRegistry,
    wl_subcompositor::WlSubcompositor,
    wl_subsurface::WlSubsurface,
    wl_surface::WlSurface,
};
use wayland_client::{delegate_noop, Connection, Dispatch, EventQueue, Proxy, QueueHandle};
use wayland_protocols::wp::linux_dmabuf::zv1::client::{
    zwp_linux_buffer_params_v1::{self, ZwpLinuxBufferParamsV1},
    zwp_linux_dmabuf_feedback_v1::{self, ZwpLinuxDmabufFeedbackV1},
    zwp_linux_dmabuf_v1::{self, ZwpLinuxDmabufV1},
};
use wayland_protocols::wp::presentation_time::client::{
    wp_presentation::{self, WpPresentation},
    wp_presentation_feedback::{self, WpPresentationFeedback},
};
use wayland_protocols::wp::viewporter::client::{
    wp_viewport::WpViewport, wp_viewporter::WpViewporter,
};

use crate::media_candidate::{NativeSurface, NativeSurfaceKind, SurfaceBox, WaylandSurfaceTarget};

// --- formats (pure) ------------------------------------------------------------------------------

/// `DRM_FORMAT_MOD_LINEAR`.
pub(crate) const DRM_FORMAT_MOD_LINEAR: u64 = 0;
/// `DRM_FORMAT_MOD_INVALID`: the implicit modifier.
pub(crate) const DRM_FORMAT_MOD_INVALID: u64 = 0x00ff_ffff_ffff_ffff;

/// A DRM fourcc as its four characters (`NV12`), or hex when they are not printable.
pub(crate) fn fourcc_name(fourcc: u32) -> String {
    let bytes = fourcc.to_le_bytes();
    if bytes.iter().all(|b| b.is_ascii_graphic() || *b == b' ') {
        String::from_utf8_lossy(&bytes).trim_end().to_owned()
    } else {
        format!("{fourcc:#010x}")
    }
}

/// A DRM format modifier by name where it is a common one, always with its value.
pub(crate) fn modifier_name(modifier: u64) -> String {
    let name = match modifier {
        DRM_FORMAT_MOD_LINEAR => Some("LINEAR"),
        DRM_FORMAT_MOD_INVALID => Some("INVALID (implicit)"),
        0x0100_0000_0000_0001 => Some("I915_X_TILED"),
        0x0100_0000_0000_0002 => Some("I915_Y_TILED"),
        0x0100_0000_0000_0003 => Some("I915_Yf_TILED"),
        0x0100_0000_0000_0004 => Some("I915_Y_TILED_CCS"),
        0x0100_0000_0000_0006 => Some("I915_Y_TILED_GEN12_RC_CCS"),
        0x0100_0000_0000_0007 => Some("I915_Y_TILED_GEN12_MC_CCS"),
        0x0100_0000_0000_0009 => Some("I915_4_TILED"),
        _ => None,
    };
    match name {
        Some(name) => format!("{name} ({modifier:#018x})"),
        None => format!("{modifier:#018x}"),
    }
}

/// The (fourcc, modifier) pairs a compositor takes as dmabufs.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct FormatSet {
    pairs: Vec<(u32, u64)>,
}

impl FormatSet {
    pub(crate) fn insert(&mut self, fourcc: u32, modifier: u64) {
        if !self.pairs.contains(&(fourcc, modifier)) {
            self.pairs.push((fourcc, modifier));
        }
    }

    pub(crate) fn supports(&self, fourcc: u32, modifier: u64) -> bool {
        self.pairs.contains(&(fourcc, modifier))
    }

    pub(crate) fn modifiers_of(&self, fourcc: u32) -> Vec<u64> {
        self.pairs
            .iter()
            .filter(|(format, _)| *format == fourcc)
            .map(|(_, modifier)| *modifier)
            .collect()
    }

    pub(crate) fn len(&self) -> usize {
        self.pairs.len()
    }
}

/// `zwp_linux_dmabuf_feedback_v1.format_table`'s contents: 16 bytes per entry, a `u32` fourcc,
/// four bytes of padding and a `u64` modifier, in the host's byte order. A trailing partial entry
/// is ignored.
pub(crate) fn parse_format_table(bytes: &[u8]) -> Vec<(u32, u64)> {
    bytes
        .as_chunks::<16>()
        .0
        .iter()
        .map(|entry| {
            let fourcc = u32::from_ne_bytes([entry[0], entry[1], entry[2], entry[3]]);
            let mut modifier = [0u8; 8];
            modifier.copy_from_slice(&entry[8..16]);
            (fourcc, u64::from_ne_bytes(modifier))
        })
        .collect()
}

/// A tranche's `formats`: `u16` indices (host order) into the format table. An index past the
/// table's end is skipped.
pub(crate) fn tranche_pairs(table: &[(u32, u64)], indices: &[u8]) -> Vec<(u32, u64)> {
    indices
        .as_chunks::<2>()
        .0
        .iter()
        .filter_map(|index| {
            table
                .get(usize::from(u16::from_ne_bytes([index[0], index[1]])))
                .copied()
        })
        .collect()
}

/// `None` when the compositor takes `fourcc` with `modifier`; otherwise the failure, naming what
/// is missing and what the compositor takes instead.
pub(crate) fn unsupported_format(
    formats: &FormatSet,
    fourcc: u32,
    modifier: u64,
) -> Option<String> {
    if formats.supports(fourcc, modifier) {
        return None;
    }
    let offered = formats.modifiers_of(fourcc);
    let instead = if offered.is_empty() {
        format!("it takes no {} dmabuf at all", fourcc_name(fourcc))
    } else {
        format!(
            "it takes {} only with [{}]",
            fourcc_name(fourcc),
            offered
                .iter()
                .map(|modifier| modifier_name(*modifier))
                .collect::<Vec<_>>()
                .join(", ")
        )
    };
    Some(format!(
        "the compositor does not accept the decoder's frames: {} with modifier {} is not among \
         the {} dmabuf formats it advertises through zwp_linux_dmabuf_v1 ({instead}). The Wayland \
         video path has no fallback: frames are never copied or decoded in software here",
        fourcc_name(fourcc),
        modifier_name(modifier),
        formats.len(),
    ))
}

/// A `frame` (pixels) fitted into `area`: the largest box of the frame's aspect inside it,
/// centred. Empty when either is.
pub(crate) fn fit_picture(frame: (u32, u32), area: SurfaceBox) -> SurfaceBox {
    let (fw, fh) = (f64::from(frame.0), f64::from(frame.1));
    if area.is_empty() || fw <= 0.0 || fh <= 0.0 {
        return SurfaceBox::default();
    }
    let (aw, ah) = (f64::from(area.width), f64::from(area.height));
    let scale = (aw / fw).min(ah / fh);
    let width = ((fw * scale).round() as i32).clamp(1, area.width);
    let height = ((fh * scale).round() as i32).clamp(1, area.height);
    SurfaceBox {
        x: area.x + (area.width - width) / 2,
        y: area.y + (area.height - height) / 2,
        width,
        height,
    }
}

/// `CLOCK_MONOTONIC` now, in nanoseconds: the clock `wp_presentation` reports in (checked at
/// connect), and the one `crate::timing::Instant` reads on Linux.
pub(crate) fn monotonic_now_ns() -> u64 {
    let mut now = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: a valid out-pointer; CLOCK_MONOTONIC always exists on Linux.
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut now) };
    (now.tv_sec as u64)
        .saturating_mul(1_000_000_000)
        .saturating_add(now.tv_nsec as u64)
}

/// An `Instant` in the past as `CLOCK_MONOTONIC` nanoseconds.
pub(crate) fn instant_to_monotonic_ns(at: crate::timing::Instant) -> u64 {
    let ago = at.elapsed().as_nanos().min(u128::from(u64::MAX)) as u64;
    monotonic_now_ns().saturating_sub(ago)
}

// --- one frame's dmabuf --------------------------------------------------------------------------

#[derive(Clone, Copy, Debug)]
struct DmaPlane {
    fd: i32,
    offset: u32,
    stride: u32,
}

/// The dmabuf planes, format and modifier of a sample.
struct DmaFrame {
    width: u32,
    height: u32,
    fourcc: u32,
    modifier: u64,
    planes: Vec<DmaPlane>,
    /// `st_ino` of the first plane's fd: stable for a pooled decoder surface.
    inode: u64,
}

fn dma_frame(sample: &gst::Sample) -> Result<DmaFrame, String> {
    let caps = sample.caps().ok_or("a sample without caps")?;
    let info = gst_video::VideoInfoDmaDrm::from_caps(caps)
        .map_err(|_| format!("not DMA_DRM caps: {caps}"))?;
    let buffer = sample.buffer().ok_or("a sample without a buffer")?;
    let meta = buffer
        .meta::<gst_video::VideoMeta>()
        .ok_or("a dmabuf frame without GstVideoMeta")?;
    let mut planes = Vec::with_capacity(meta.n_planes() as usize);
    for plane in 0..meta.n_planes() as usize {
        let offset = meta.offset()[plane];
        let (memories, skip) = buffer
            .find_memory(offset..offset + 1)
            .ok_or("a plane outside its buffer")?;
        let memory = buffer.peek_memory(memories.start);
        let dmabuf = memory
            .downcast_memory_ref::<gst_allocators::DmaBufMemory>()
            .ok_or("a plane that is not dmabuf memory")?;
        planes.push(DmaPlane {
            fd: dmabuf.fd(),
            offset: u32::try_from(skip + memory.offset())
                .map_err(|_| "a plane offset past 4 GiB")?,
            stride: u32::try_from(meta.stride()[plane]).map_err(|_| "a negative plane stride")?,
        });
    }
    let first = planes.first().ok_or("a frame with no planes")?.fd;
    // SAFETY: fstat on an fd the buffer keeps open, into a zeroed stat.
    let inode = unsafe {
        let mut stat: libc::stat = std::mem::zeroed();
        if libc::fstat(first, &mut stat) != 0 {
            return Err("fstat on the frame's dmabuf failed".into());
        }
        stat.st_ino
    };
    Ok(DmaFrame {
        width: info.width(),
        height: info.height(),
        fourcc: info.fourcc(),
        modifier: info.modifier(),
        planes,
        inode,
    })
}

// --- hooks ---------------------------------------------------------------------------------------

/// What is known of a frame when it is presented: carried to its presentation feedback.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct FrameStamp {
    /// When it left the decoder (`CLOCK_MONOTONIC` ns).
    pub(crate) decoded_ns: Option<u64>,
    /// The sender's `abs-capture-time` (NTP-64), for glass-to-glass.
    pub(crate) capture_ntp64: Option<u64>,
}

/// One `wp_presentation_feedback.presented`.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Presented {
    /// When the frame turned to light, per the compositor, in its presentation clock.
    pub(crate) presented_ns: u64,
    /// The output's refresh period, ns (0: unknown).
    pub(crate) refresh_ns: u32,
    /// When it was committed (`CLOCK_MONOTONIC` ns).
    pub(crate) submitted_ns: u64,
    pub(crate) stamp: FrameStamp,
    /// The presentation clock is `CLOCK_MONOTONIC`, so `presented_ns` compares with the other
    /// times here.
    pub(crate) monotonic: bool,
}

/// Where presentation feedback goes (called on the streaming thread, from the present that
/// dispatches it).
pub(crate) trait PresentHooks: Send + Sync {
    fn presented(&self, presented: Presented);
    /// The compositor replaced the frame before showing it.
    fn discarded(&self);
}

// --- the connection ------------------------------------------------------------------------------

struct FeedbackData {
    submitted_ns: u64,
    stamp: FrameStamp,
}

struct BufferData {
    inode: u64,
}

struct State {
    /// The v4 format table, as last sent.
    table: Vec<(u32, u64)>,
    /// The formats of the feedback being received (v4), until its `done`.
    incoming: FormatSet,
    formats: FormatSet,
    feedback_done: bool,
    clock_id: Option<u32>,
    /// Samples whose dmabuf the compositor may still read, by inode; dropped on `release`.
    held: HashMap<u64, gst::Sample>,
    hooks: Arc<dyn PresentHooks>,
    monotonic: bool,
    /// The compositor's main device (`dev_t`), from v4's default feedback.
    main_device: Option<u64>,
}

/// The picture surface: a subsurface of the shell's.
struct Picture {
    parent: WlSurface,
    surface: WlSurface,
    subsurface: WlSubsurface,
    viewport: WpViewport,
    /// Where it was last put (in the parent's coordinates).
    placed: Option<SurfaceBox>,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct BufferKey {
    inode: u64,
    width: u32,
    height: u32,
    fourcc: u32,
    modifier: u64,
}

/// Imported buffers kept at most this many; past it, the ones the compositor is not holding go.
const BUFFER_CACHE: usize = 32;

struct Inner {
    conn: Connection,
    queue: EventQueue<State>,
    qh: QueueHandle<State>,
    state: State,
    compositor: WlCompositor,
    subcompositor: WlSubcompositor,
    viewporter: WpViewporter,
    presentation: Option<WpPresentation>,
    dmabuf: ZwpLinuxDmabufV1,
    /// v4's default feedback (format updates may follow the first).
    feedback: Option<ZwpLinuxDmabufFeedbackV1>,
    picture: Option<Picture>,
    buffers: HashMap<BufferKey, WlBuffer>,
    /// The (fourcc, modifier) last checked against the compositor's formats.
    checked: Option<(u32, u64)>,
}

impl Inner {
    fn dispatch(&mut self) {
        if let Err(error) = self.queue.dispatch_pending(&mut self.state) {
            crate::log_line!("photon-wayland: event dispatch failed: {error}");
        }
    }

    fn ensure_picture(&mut self, parent: *mut std::ffi::c_void) -> Result<&mut Picture, String> {
        if self.picture.is_none() {
            // SAFETY: the shell's live `wl_surface*` (read under the target's gate, which the
            // caller holds).
            let id = unsafe { ObjectId::from_ptr(WlSurface::interface(), parent.cast()) }
                .map_err(|_| "the shell's video surface is not a valid wl_surface".to_owned())?;
            let parent = WlSurface::from_id(&self.conn, id)
                .map_err(|_| "the shell's video surface is not a valid wl_surface".to_owned())?;
            let surface = self.compositor.create_surface(&self.qh, ());
            let subsurface = self
                .subcompositor
                .get_subsurface(&surface, &parent, &self.qh, ());
            // Above the shell's letterbox (a new subsurface's default), presenting on its own.
            subsurface.set_desync();
            let region = self.compositor.create_region(&self.qh, ());
            surface.set_input_region(Some(&region));
            region.destroy();
            let viewport = self.viewporter.get_viewport(&surface, &self.qh, ());
            self.picture = Some(Picture {
                parent,
                surface,
                subsurface,
                viewport,
                placed: None,
            });
        }
        Ok(self.picture.as_mut().expect("just made"))
    }

    fn buffer_for(&mut self, frame: &DmaFrame) -> WlBuffer {
        let key = BufferKey {
            inode: frame.inode,
            width: frame.width,
            height: frame.height,
            fourcc: frame.fourcc,
            modifier: frame.modifier,
        };
        if let Some(buffer) = self.buffers.get(&key) {
            return buffer.clone();
        }
        if self.buffers.len() >= BUFFER_CACHE {
            let held = &self.state.held;
            self.buffers.retain(|key, buffer| {
                let keep = held.contains_key(&key.inode);
                if !keep {
                    buffer.destroy();
                }
                keep
            });
        }
        let params = self.dmabuf.create_params(&self.qh, ());
        for (index, plane) in frame.planes.iter().enumerate() {
            // SAFETY: the fd belongs to a buffer the sample keeps alive for this call;
            // wayland-client duplicates it into the request.
            let fd = unsafe { BorrowedFd::borrow_raw(plane.fd) };
            params.add(
                fd,
                index as u32,
                plane.offset,
                plane.stride,
                (frame.modifier >> 32) as u32,
                (frame.modifier & 0xffff_ffff) as u32,
            );
        }
        let buffer = params.create_immed(
            frame.width as i32,
            frame.height as i32,
            frame.fourcc,
            zwp_linux_buffer_params_v1::Flags::empty(),
            &self.qh,
            BufferData { inode: frame.inode },
        );
        params.destroy();
        self.buffers.insert(key, buffer.clone());
        buffer
    }

    /// Destroy everything this connection made (the target is live: the caller holds its gate).
    fn destroy(&mut self) {
        for (_, buffer) in self.buffers.drain() {
            buffer.destroy();
        }
        if let Some(picture) = self.picture.take() {
            picture.viewport.destroy();
            picture.subsurface.destroy();
            picture.surface.destroy();
        }
        if let Some(feedback) = &self.feedback {
            feedback.destroy();
        }
        self.viewporter.destroy();
        self.subcompositor.destroy();
        self.dmabuf.destroy();
        if let Some(presentation) = &self.presentation {
            presentation.destroy();
        }
        let _ = self.conn.flush();
    }
}

/// The objects [`Presenter::connect`] bound so far, destroyed (newest first) and flushed if it
/// returns early; nothing once disarmed. Dropped while the caller holds the target's gate.
struct Unbind {
    conn: Connection,
    destroy: Vec<Box<dyn FnOnce()>>,
}

impl Unbind {
    fn new(conn: Connection) -> Self {
        Unbind {
            conn,
            destroy: Vec::new(),
        }
    }

    fn push(&mut self, destroy: impl FnOnce() + 'static) {
        self.destroy.push(Box::new(destroy));
    }

    /// The connect succeeded: the objects are the presenter's now.
    fn disarm(&mut self) {
        self.destroy.clear();
    }
}

impl Drop for Unbind {
    fn drop(&mut self) {
        if self.destroy.is_empty() {
            return;
        }
        while let Some(destroy) = self.destroy.pop() {
            destroy();
        }
        let _ = self.conn.flush();
    }
}

/// What a present did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Outcome {
    /// Attached and committed.
    Presented,
    /// The shell has retired its surface: nothing was sent.
    Retired,
    /// The shell's region is empty (not laid out yet): nothing was sent.
    NoRoom,
}

/// Why a frame could not be presented.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PresentError {
    /// The compositor does not take the decoder's format: every frame will fail the same way.
    Unsupported(String),
    /// This frame failed (a malformed sample, a flush error).
    Failed(String),
}

/// The engine's (or the local player's) presenter on one shell target. See the module docs.
pub(crate) struct Presenter {
    target: Arc<WaylandSurfaceTarget>,
    inner: Mutex<Option<Inner>>,
}

impl Presenter {
    /// Open a connection on the target's display and read the compositor's dmabuf formats.
    pub(crate) fn connect(
        target: Arc<WaylandSurfaceTarget>,
        hooks: Arc<dyn PresentHooks>,
    ) -> Result<Self, String> {
        let guard = target.lock();
        let display = guard
            .display()
            .ok_or("the shell's video surface is already retired")?;
        // SAFETY: the shell's live `wl_display*` (under the gate). Every later use of this
        // connection is under the gate too, and only while the target is live.
        let backend = unsafe { Backend::from_foreign_display(display.cast()) };
        let conn = Connection::from_backend(backend);
        let (globals, mut queue) = registry_queue_init::<State>(&conn)
            .map_err(|error| format!("the Wayland registry: {error}"))?;
        let qh = queue.handle();
        // Every object bound from here is destroyed again if the connect fails (under the gate,
        // which is still held: `unbind` drops before `guard`).
        let mut unbind = Unbind::new(conn.clone());
        // `wl_compositor` has no destructor request.
        let compositor: WlCompositor = globals
            .bind(&qh, 4..=6, ())
            .map_err(|error| format!("wl_compositor v4+: {error}"))?;
        let subcompositor: WlSubcompositor = globals
            .bind(&qh, 1..=1, ())
            .map_err(|error| format!("wl_subcompositor: {error}"))?;
        unbind.push({
            let subcompositor = subcompositor.clone();
            move || subcompositor.destroy()
        });
        let viewporter: WpViewporter = globals
            .bind(&qh, 1..=1, ())
            .map_err(|error| format!("the compositor has no wp_viewporter: {error}"))?;
        unbind.push({
            let viewporter = viewporter.clone();
            move || viewporter.destroy()
        });
        let dmabuf: ZwpLinuxDmabufV1 = globals.bind(&qh, 3..=4, ()).map_err(|error| {
            format!("the compositor has no zwp_linux_dmabuf_v1 v3 or later: {error}")
        })?;
        unbind.push({
            let dmabuf = dmabuf.clone();
            move || dmabuf.destroy()
        });
        let presentation: Option<WpPresentation> = globals.bind(&qh, 1..=2, ()).ok();
        if let Some(presentation) = &presentation {
            let presentation = presentation.clone();
            unbind.push(move || presentation.destroy());
        }
        let feedback = (dmabuf.version() >= 4).then(|| dmabuf.get_default_feedback(&qh, ()));
        if let Some(feedback) = &feedback {
            let feedback = feedback.clone();
            // Before the factory it came from (pushed last, run first).
            unbind.push(move || feedback.destroy());
        }
        let mut state = State {
            table: Vec::new(),
            incoming: FormatSet::default(),
            formats: FormatSet::default(),
            feedback_done: false,
            clock_id: None,
            held: HashMap::new(),
            hooks,
            monotonic: false,
            main_device: None,
        };
        // v3's format events and v4's whole default feedback arrive within two round trips.
        for _ in 0..3 {
            queue
                .roundtrip(&mut state)
                .map_err(|error| format!("a Wayland round trip: {error}"))?;
            if dmabuf.version() < 4 || state.feedback_done {
                break;
            }
        }
        state.monotonic = state.clock_id == Some(libc::CLOCK_MONOTONIC as u32);
        crate::log_line!(
            "photon-wayland: connected on the shell's display: zwp_linux_dmabuf_v1 v{} ({} \
             formats), wp_presentation {} (clock {})",
            dmabuf.version(),
            state.formats.len(),
            if presentation.is_some() {
                "yes"
            } else {
                "absent: no scanout timing"
            },
            match state.clock_id {
                Some(id) if state.monotonic => format!("{id}, CLOCK_MONOTONIC"),
                Some(id) => format!("{id}, not CLOCK_MONOTONIC: no latency figures"),
                None => "unknown".into(),
            },
        );
        if state.formats.len() == 0 {
            return Err(
                "the compositor advertised no dmabuf formats through zwp_linux_dmabuf_v1".into(),
            );
        }
        unbind.disarm();
        drop(unbind);
        drop(guard);
        Ok(Presenter {
            target,
            inner: Mutex::new(Some(Inner {
                conn,
                queue,
                qh,
                state,
                compositor,
                subcompositor,
                viewporter,
                presentation,
                dmabuf,
                feedback,
                picture: None,
                buffers: HashMap::new(),
                checked: None,
            })),
        })
    }

    /// The compositor's main device, as a render node (`/dev/dri/renderD128`), when its v4
    /// feedback named one and the node is found.
    pub(crate) fn render_node(&self) -> Option<String> {
        let slot = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        slot.as_ref()
            .and_then(|inner| inner.state.main_device)
            .and_then(render_node_of)
    }

    /// Present `sample` now. See the module docs.
    pub(crate) fn present(
        &self,
        sample: gst::Sample,
        stamp: FrameStamp,
    ) -> Result<Outcome, PresentError> {
        let frame = dma_frame(&sample).map_err(PresentError::Failed)?;
        let mut slot = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        let inner = slot
            .as_mut()
            .ok_or_else(|| PresentError::Failed("the presenter is closed".into()))?;
        if inner.checked != Some((frame.fourcc, frame.modifier)) {
            if let Some(message) =
                unsupported_format(&inner.state.formats, frame.fourcc, frame.modifier)
            {
                return Err(PresentError::Unsupported(message));
            }
            crate::log_line!(
                "photon-wayland: presenting the decoder's {}x{} {} {} dmabufs on the shell's \
                 subsurface (zero-copy: full-frame CPU copies = 0)",
                frame.width,
                frame.height,
                fourcc_name(frame.fourcc),
                modifier_name(frame.modifier),
            );
            inner.checked = Some((frame.fourcc, frame.modifier));
        }

        let guard = self.target.lock();
        let Some(parent) = guard.surface() else {
            return Ok(Outcome::Retired);
        };
        inner.dispatch();
        let area = guard.picture_area();
        if area.is_empty() {
            return Ok(Outcome::NoRoom);
        }
        let fitted = fit_picture((frame.width, frame.height), area);
        inner.ensure_picture(parent).map_err(PresentError::Failed)?;
        let buffer = inner.buffer_for(&frame);
        let inode = frame.inode;
        inner.state.held.insert(inode, sample);
        let submitted_ns = monotonic_now_ns();
        let Inner {
            picture,
            presentation,
            qh,
            conn,
            ..
        } = inner;
        let picture = picture.as_mut().expect("ensured above");
        let moved = picture.placed != Some(fitted);
        if moved {
            picture.subsurface.set_position(fitted.x, fitted.y);
            picture
                .viewport
                .set_destination(fitted.width, fitted.height);
            picture.placed = Some(fitted);
        }
        picture.surface.attach(Some(&buffer), 0, 0);
        picture.surface.damage_buffer(0, 0, i32::MAX, i32::MAX);
        if let Some(presentation) = presentation {
            presentation.feedback(
                &picture.surface,
                qh,
                FeedbackData {
                    submitted_ns,
                    stamp,
                },
            );
        }
        picture.surface.commit();
        if moved {
            // A subsurface's position applies at its parent's commit. The shell commits its own
            // state at once whenever it changes it (under this same gate), so this commit carries
            // nothing of the shell's but the new position.
            picture.parent.commit();
        }
        match conn.flush() {
            Ok(()) => {}
            // The socket is full: the requests stay queued and go with the next flush.
            Err(wayland_backend::client::WaylandError::Io(error))
                if error.kind() == std::io::ErrorKind::WouldBlock => {}
            Err(error) => return Err(PresentError::Failed(format!("Wayland flush: {error}"))),
        }
        drop(guard);
        Ok(Outcome::Presented)
    }
}

impl Presenter {
    /// Close the connection now: destroy its objects and release the samples the compositor was
    /// holding, while the shell's surface is still live. The engine calls this as the pipeline
    /// stops, before the session reports finished and the shell retires the surface; a present
    /// after it fails ("closed"). Idempotent; dropping the presenter closes it too.
    pub(crate) fn close(&self) {
        let inner = self
            .inner
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(inner) = inner {
            self.close_inner(inner);
        }
    }

    fn close_inner(&self, mut inner: Inner) {
        let guard = self.target.lock();
        if guard.is_live() {
            inner.dispatch();
            inner.destroy();
            drop(inner);
        } else {
            // The shell retired the surface first (it should have stopped the pipeline before):
            // the display may be gone, so nothing of this connection may touch it again, not even
            // its queue's destruction. Its proxies are left to the client's disconnect; the
            // samples it held (the decoder's VA surfaces) touch no Wayland object and are released.
            crate::log_line!(
                "photon-wayland: the shell retired its video surface before the pipeline \
                 stopped; this connection's objects are left to the client's disconnect"
            );
            let held = std::mem::take(&mut inner.state.held);
            std::mem::forget(inner);
            drop(held);
        }
        drop(guard);
    }
}

impl Drop for Presenter {
    fn drop(&mut self) {
        let inner = self
            .inner
            .get_mut()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(inner) = inner {
            self.close_inner(inner);
        }
    }
}

impl Dispatch<WlRegistry, GlobalListContents> for State {
    fn event(
        _: &mut Self,
        _: &WlRegistry,
        _: wayland_client::protocol::wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ZwpLinuxDmabufV1, ()> for State {
    fn event(
        state: &mut Self,
        _: &ZwpLinuxDmabufV1,
        event: zwp_linux_dmabuf_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        // v3 only (v4 sends formats through feedback instead).
        match event {
            zwp_linux_dmabuf_v1::Event::Modifier {
                format,
                modifier_hi,
                modifier_lo,
            } => state.formats.insert(
                format,
                (u64::from(modifier_hi) << 32) | u64::from(modifier_lo),
            ),
            zwp_linux_dmabuf_v1::Event::Format { format } => {
                state.formats.insert(format, DRM_FORMAT_MOD_INVALID)
            }
            _ => {}
        }
    }
}

impl Dispatch<ZwpLinuxDmabufFeedbackV1, ()> for State {
    fn event(
        state: &mut Self,
        _: &ZwpLinuxDmabufFeedbackV1,
        event: zwp_linux_dmabuf_feedback_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            zwp_linux_dmabuf_feedback_v1::Event::FormatTable { fd, size } => {
                state.table = read_format_table(fd.as_raw_fd(), size as usize);
                state.incoming = FormatSet::default();
            }
            zwp_linux_dmabuf_feedback_v1::Event::TrancheFormats { indices } => {
                for (fourcc, modifier) in tranche_pairs(&state.table, &indices) {
                    state.incoming.insert(fourcc, modifier);
                }
            }
            zwp_linux_dmabuf_feedback_v1::Event::MainDevice { device } => {
                state.main_device = dev_t_from_bytes(&device);
            }
            zwp_linux_dmabuf_feedback_v1::Event::Done => {
                if state.incoming.len() > 0 {
                    state.formats = std::mem::take(&mut state.incoming);
                }
                state.feedback_done = true;
            }
            _ => {}
        }
    }
}

/// A `dev_t` as `main_device` and `tranche_target_device` carry it: the native-endian bytes.
pub(crate) fn dev_t_from_bytes(bytes: &[u8]) -> Option<u64> {
    match bytes.len() {
        8 => Some(u64::from_ne_bytes(bytes.try_into().ok()?)),
        4 => Some(u64::from(u32::from_ne_bytes(bytes.try_into().ok()?))),
        _ => None,
    }
}

/// The render node of the DRM device `dev` (a primary `card` node or a render node): from sysfs,
/// or failing that by matching `/dev/dri/renderD*` itself.
pub(crate) fn render_node_of(dev: u64) -> Option<String> {
    let (major, minor) = (libc::major(dev), libc::minor(dev));
    let from_sysfs = std::fs::read_dir(format!("/sys/dev/char/{major}:{minor}/device/drm"))
        .ok()
        .and_then(|entries| {
            entries
                .flatten()
                .map(|entry| entry.file_name().to_string_lossy().into_owned())
                .find(|name| name.starts_with("renderD"))
        })
        .map(|name| format!("/dev/dri/{name}"));
    from_sysfs.or_else(|| {
        use std::os::unix::fs::MetadataExt;
        std::fs::read_dir("/dev/dri")
            .ok()?
            .flatten()
            .find_map(|entry| {
                let name = entry.file_name().to_string_lossy().into_owned();
                let rdev = entry.metadata().ok()?.rdev();
                (name.starts_with("renderD") && rdev == dev).then(|| format!("/dev/dri/{name}"))
            })
    })
}

/// No feedback wanted: a presenter opened only to ask the compositor which GPU it draws on.
struct NoHooks;

impl PresentHooks for NoHooks {
    fn presented(&self, _: Presented) {}
    fn discarded(&self) {}
}

/// The compositor's render node for `target`'s display, for choosing the decoder before the
/// session's presenter exists. `None` when the compositor has no v4 feedback or the device is
/// not found; the caller then takes any VA decoder.
pub(crate) fn compositor_render_node(target: &Arc<WaylandSurfaceTarget>) -> Option<String> {
    match Presenter::connect(Arc::clone(target), Arc::new(NoHooks)) {
        Ok(presenter) => presenter.render_node(),
        Err(error) => {
            crate::log_line!("photon-wayland: the compositor's GPU could not be read: {error}");
            None
        }
    }
}

/// The format table, mapped read-only and copied (the protocol's way to read it).
fn read_format_table(fd: i32, size: usize) -> Vec<(u32, u64)> {
    if size == 0 {
        return Vec::new();
    }
    // SAFETY: a private read-only mapping of the compositor's table fd, of the size it gave;
    // copied out and unmapped before returning.
    unsafe {
        let map = libc::mmap(
            std::ptr::null_mut(),
            size,
            libc::PROT_READ,
            libc::MAP_PRIVATE,
            fd,
            0,
        );
        if map == libc::MAP_FAILED {
            crate::log_line!("photon-wayland: the dmabuf format table could not be mapped");
            return Vec::new();
        }
        let table = parse_format_table(std::slice::from_raw_parts(map.cast::<u8>(), size));
        libc::munmap(map, size);
        table
    }
}

impl Dispatch<WpPresentation, ()> for State {
    fn event(
        state: &mut Self,
        _: &WpPresentation,
        event: wp_presentation::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wp_presentation::Event::ClockId { clk_id } = event {
            state.clock_id = Some(clk_id);
        }
    }
}

impl Dispatch<WpPresentationFeedback, FeedbackData> for State {
    fn event(
        state: &mut Self,
        _: &WpPresentationFeedback,
        event: wp_presentation_feedback::Event,
        data: &FeedbackData,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wp_presentation_feedback::Event::Presented {
                tv_sec_hi,
                tv_sec_lo,
                tv_nsec,
                refresh,
                ..
            } => {
                let secs = (u64::from(tv_sec_hi) << 32) | u64::from(tv_sec_lo);
                state.hooks.presented(Presented {
                    presented_ns: secs
                        .saturating_mul(1_000_000_000)
                        .saturating_add(u64::from(tv_nsec)),
                    refresh_ns: refresh,
                    submitted_ns: data.submitted_ns,
                    stamp: data.stamp,
                    monotonic: state.monotonic,
                });
            }
            wp_presentation_feedback::Event::Discarded => state.hooks.discarded(),
            _ => {}
        }
    }
}

impl Dispatch<WlBuffer, BufferData> for State {
    fn event(
        state: &mut Self,
        _: &WlBuffer,
        event: wl_buffer::Event,
        data: &BufferData,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_buffer::Event::Release = event {
            state.held.remove(&data.inode);
        }
    }
}

delegate_noop!(State: ignore WlCompositor);
delegate_noop!(State: ignore WlSubcompositor);
delegate_noop!(State: ignore WlSurface);
delegate_noop!(State: ignore WlSubsurface);
delegate_noop!(State: ignore WlRegion);
delegate_noop!(State: ignore WpViewporter);
delegate_noop!(State: ignore WpViewport);
delegate_noop!(State: ignore ZwpLinuxBufferParamsV1);

// --- the appsink -------------------------------------------------------------------------------

/// The tail's elements: `capsfilter (DMABuf, DMA_DRM) ! appsink`, unclocked, asking upstream for
/// `GstVideoMeta` (DMA_DRM consumers read strides and offsets from it, and the VA elements refuse
/// to negotiate without it). The caller sets the appsink's callbacks.
pub(crate) fn tail_elements() -> anyhow::Result<(gst::Element, gst_app::AppSink)> {
    let caps = gst::Caps::builder("video/x-raw")
        .features(["memory:DMABuf"])
        .field("format", "DMA_DRM")
        .build();
    let capsfilter = gst::ElementFactory::make("capsfilter")
        .name("decoded-video-caps")
        .property("caps", caps)
        .build()?;
    let sink = gst_app::AppSink::builder()
        .name("video-sink")
        // Present on arrival, as the Apple appsink does.
        .sync(false)
        .max_buffers(2)
        // Latest wins, as the Apple appsink's `drop=true`.
        .leaky_type(gst_app::AppLeakyType::Downstream)
        .enable_last_sample(false)
        .build();
    sink.static_pad("sink")
        .ok_or_else(|| anyhow::anyhow!("appsink has no sink pad"))?
        .add_probe(gst::PadProbeType::QUERY_DOWNSTREAM, |_, info| {
            if let Some(gst::QueryViewMut::Allocation(query)) =
                info.query_mut().map(|query| query.view_mut())
            {
                query.add_allocation_meta::<gst_video::VideoMeta>(None);
            }
            gst::PadProbeReturn::Ok
        });
    Ok((capsfilter, sink))
}

// --- development: a local file on the shell's subsurface -----------------------------------------

/// A local H.264 file playing on the shell's video surface (development only: the GPUI shell's
/// debug `PHOTON_DEV_LOCAL_VIDEO`). Stops on drop, before the caller retires the surface.
pub struct LocalPlayback {
    pipeline: Option<gst::Pipeline>,
    /// Closed once the pipeline has stopped, while the surface is still live.
    presenter: Arc<Presenter>,
    stop: Arc<AtomicBool>,
    bus: Option<std::thread::JoinHandle<()>>,
}

impl Drop for LocalPlayback {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(bus) = self.bus.take() {
            let _ = bus.join();
        }
        if let Some(pipeline) = self.pipeline.take() {
            // Synchronous: the streaming thread has stopped when this returns.
            let _ = pipeline.set_state(gst::State::Null);
        }
        // Its objects destroyed and its samples released while the surface is still live.
        self.presenter.close();
    }
}

/// The local player's figures, logged every two seconds.
#[derive(Default)]
struct LocalStats {
    window_started: Option<crate::timing::Instant>,
    presented: u64,
    discarded: u64,
    latency_ms: Vec<f64>,
    commit_ms: Vec<f64>,
    previous_ns: Option<u64>,
    intervals_ms: Vec<f64>,
}

struct LocalHooks(Mutex<LocalStats>);

fn percentile(values: &mut [f64], p: f64) -> f64 {
    if values.is_empty() {
        return f64::NAN;
    }
    values.sort_by(|a, b| a.total_cmp(b));
    values[((values.len() - 1) as f64 * p).round() as usize]
}

impl PresentHooks for LocalHooks {
    fn presented(&self, presented: Presented) {
        let mut stats = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let now = crate::timing::Instant::now();
        let started = *stats.window_started.get_or_insert(now);
        stats.presented += 1;
        if presented.monotonic {
            if let Some(decoded) = presented.stamp.decoded_ns {
                stats
                    .latency_ms
                    .push(presented.presented_ns.saturating_sub(decoded) as f64 / 1e6);
            }
        }
        if presented.monotonic {
            stats.commit_ms.push(
                presented
                    .presented_ns
                    .saturating_sub(presented.submitted_ns) as f64
                    / 1e6,
            );
        }
        if let Some(previous) = stats.previous_ns.replace(presented.presented_ns) {
            stats
                .intervals_ms
                .push(presented.presented_ns.saturating_sub(previous) as f64 / 1e6);
        }
        let elapsed = now.duration_since(started).as_secs_f64();
        if elapsed >= 2.0 {
            let fps = stats.presented as f64 / elapsed;
            let (p50, p95) = {
                let latency = &mut stats.latency_ms;
                (percentile(latency, 0.5), percentile(latency, 0.95))
            };
            let interval = percentile(&mut stats.intervals_ms, 0.5);
            let commit = percentile(&mut stats.commit_ms, 0.5);
            crate::log_line!(
                "photon-video-local: presented_fps={fps:.1} decode_to_scanout_ms p50={p50:.1} \
                 p95={p95:.1} commit_to_scanout_p50_ms={commit:.1} interval_p50_ms={interval:.2} \
                 discarded={} refresh_ms={:.2}",
                stats.discarded,
                f64::from(presented.refresh_ns) / 1e6,
            );
            let previous = stats.previous_ns;
            *stats = LocalStats {
                previous_ns: previous,
                ..LocalStats::default()
            };
        }
    }

    fn discarded(&self) {
        let mut stats = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        stats.discarded += 1;
        stats.previous_ns = None;
    }
}

/// Play the H.264 MP4 at `path` on `surface` (the GPUI shell's [`NativeSurface::wayland`]),
/// looping, through the same hardware decoder and present tail a session uses:
/// `filesrc ! qtdemux ! h264parse ! identity sync=true ! <hardware decoder> ! <this tail>`. The
/// clock sits before the decoder, so frames arrive at the file's rate, as a live stream's do, and
/// each is presented on arrival. Development only.
pub fn play_local_file(
    path: &std::path::Path,
    surface: NativeSurface,
) -> anyhow::Result<LocalPlayback> {
    if surface.kind != NativeSurfaceKind::Wayland {
        anyhow::bail!("a local file plays only on the GPUI shell's Wayland surface");
    }
    let target = WaylandSurfaceTarget::resolve(surface.handle)
        .ok_or_else(|| anyhow::anyhow!("the surface's handle names no shell video surface"))?;
    super::initialize_gstreamer()?;
    let pipeline = gst::Pipeline::new();
    let source = gst::ElementFactory::make("filesrc")
        .property("location", path.to_string_lossy().as_ref())
        .build()?;
    let demux = gst::ElementFactory::make("qtdemux").build()?;
    let parse = gst::ElementFactory::make("h264parse").build()?;
    let clock = gst::ElementFactory::make("identity")
        .property("sync", true)
        .build()?;
    let hooks: Arc<dyn PresentHooks> = Arc::new(LocalHooks(Mutex::new(LocalStats::default())));
    let presenter = Arc::new(Presenter::connect(target, hooks).map_err(anyhow::Error::msg)?);
    let sink_presenter = Arc::clone(&presenter);
    let decoder = super::linux::make_video_decoder_for(
        super::VideoCodec::H264,
        &super::linux::DecodeTail::Wayland {
            render_node: presenter.render_node(),
        },
    )?;
    let (capsfilter, sink) = tail_elements()?;
    pipeline.add_many([&source, &demux, &parse, &clock, &decoder, &capsfilter])?;
    pipeline.add(&sink)?;
    source.link(&demux)?;
    gst::Element::link_many([&parse, &clock, &decoder, &capsfilter])?;
    capsfilter.link(&sink)?;
    let parse_sink = parse
        .static_pad("sink")
        .ok_or_else(|| anyhow::anyhow!("h264parse has no sink pad"))?;
    demux.connect_pad_added(move |_, pad| {
        if pad.name().starts_with("video") && !parse_sink.is_linked() {
            if let Err(error) = pad.link(&parse_sink) {
                crate::log_line!("photon-video-local: qtdemux would not link: {error:?}");
            }
        }
    });

    let failed = AtomicBool::new(false);
    sink.set_callbacks(
        gst_app::AppSinkCallbacks::builder()
            .new_sample(move |sink| {
                let sample = sink.pull_sample().map_err(|_| gst::FlowError::Eos)?;
                let stamp = FrameStamp {
                    decoded_ns: Some(monotonic_now_ns()),
                    capture_ntp64: None,
                };
                match sink_presenter.present(sample, stamp) {
                    Ok(_) => Ok(gst::FlowSuccess::Ok),
                    Err(PresentError::Unsupported(message)) => {
                        crate::log_line!("photon-video-local: {message}");
                        Err(gst::FlowError::NotSupported)
                    }
                    Err(PresentError::Failed(message)) => {
                        if !failed.swap(true, Ordering::Relaxed) {
                            crate::log_line!("photon-video-local: a frame failed: {message}");
                        }
                        Ok(gst::FlowSuccess::Ok)
                    }
                }
            })
            .build(),
    );

    pipeline.set_state(gst::State::Playing)?;
    crate::log_line!(
        "photon-video-local: playing {} through {} on the shell's subsurface",
        path.display(),
        decoder
            .factory()
            .map(|factory| factory.name().to_string())
            .unwrap_or_default(),
    );
    let stop = Arc::new(AtomicBool::new(false));
    let bus = pipeline
        .bus()
        .ok_or_else(|| anyhow::anyhow!("the pipeline has no bus"))?;
    let looping = pipeline.clone();
    let stopping = Arc::clone(&stop);
    let bus_thread = std::thread::Builder::new()
        .name("photon-video-local".into())
        .spawn(move || {
            while !stopping.load(Ordering::SeqCst) {
                let Some(message) = bus.timed_pop(gst::ClockTime::from_mseconds(100)) else {
                    continue;
                };
                match message.view() {
                    gst::MessageView::Eos(_) => {
                        let _ = looping.seek_simple(
                            gst::SeekFlags::FLUSH | gst::SeekFlags::KEY_UNIT,
                            gst::ClockTime::ZERO,
                        );
                    }
                    gst::MessageView::Error(error) => {
                        crate::log_line!(
                            "photon-video-local: {} ({})",
                            error.error(),
                            error.debug().unwrap_or_default()
                        );
                        break;
                    }
                    _ => {}
                }
            }
        })?;
    Ok(LocalPlayback {
        pipeline: Some(pipeline),
        presenter,
        stop,
        bus: Some(bus_thread),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const NV12: u32 = u32::from_le_bytes(*b"NV12");
    const P010: u32 = u32::from_le_bytes(*b"P010");
    const Y_TILED: u64 = 0x0100_0000_0000_0002;

    #[test]
    fn fourccs_and_modifiers_have_readable_names() {
        assert_eq!(fourcc_name(NV12), "NV12");
        assert_eq!(fourcc_name(0x0102_0304), "0x01020304");
        assert_eq!(modifier_name(Y_TILED), "I915_Y_TILED (0x0100000000000002)");
        assert_eq!(modifier_name(0x0500_0000_0000_0001), "0x0500000000000001");
    }

    /// The v4 table is 16-byte entries (fourcc, padding, modifier) in host order, and a tranche
    /// picks entries by `u16` index; an index past the table is skipped.
    #[test]
    fn the_format_table_and_a_tranche_parse() {
        let mut bytes = Vec::new();
        for (fourcc, modifier) in [(NV12, DRM_FORMAT_MOD_LINEAR), (NV12, Y_TILED), (P010, 0)] {
            bytes.extend_from_slice(&fourcc.to_ne_bytes());
            bytes.extend_from_slice(&[0; 4]);
            bytes.extend_from_slice(&modifier.to_ne_bytes());
        }
        bytes.extend_from_slice(&[1, 2, 3]);
        let table = parse_format_table(&bytes);
        assert_eq!(
            table,
            vec![(NV12, DRM_FORMAT_MOD_LINEAR), (NV12, Y_TILED), (P010, 0)]
        );
        let indices: Vec<u8> = [1u16, 7, 2]
            .iter()
            .flat_map(|index| index.to_ne_bytes())
            .collect();
        assert_eq!(
            tranche_pairs(&table, &indices),
            vec![(NV12, Y_TILED), (P010, 0)]
        );
    }

    /// The decoder's exact fourcc and modifier must be advertised; the failure names what is
    /// missing and what the compositor takes instead.
    #[test]
    fn a_format_the_compositor_did_not_advertise_fails_by_name() {
        let mut formats = FormatSet::default();
        formats.insert(NV12, DRM_FORMAT_MOD_LINEAR);
        formats.insert(NV12, DRM_FORMAT_MOD_LINEAR);
        assert_eq!(formats.len(), 1);
        assert!(unsupported_format(&formats, NV12, DRM_FORMAT_MOD_LINEAR).is_none());

        let tiled = unsupported_format(&formats, NV12, Y_TILED).expect("unsupported");
        assert!(tiled.contains("NV12 with modifier I915_Y_TILED"), "{tiled}");
        assert!(tiled.contains("only with [LINEAR"), "{tiled}");

        let p010 = unsupported_format(&formats, P010, DRM_FORMAT_MOD_LINEAR).expect("unsupported");
        assert!(p010.contains("takes no P010 dmabuf at all"), "{p010}");

        // The implicit modifier matches only itself, not an explicit one.
        formats.insert(P010, DRM_FORMAT_MOD_INVALID);
        assert!(unsupported_format(&formats, P010, Y_TILED).is_some());
        assert!(unsupported_format(&formats, P010, DRM_FORMAT_MOD_INVALID).is_none());
    }

    /// The picture keeps its aspect, centred in the room: pillarboxed in a wide room, letterboxed
    /// in a tall one, offset by the room's own origin.
    #[test]
    fn the_picture_fits_its_room_keeping_its_aspect() {
        let room = |x, y, width, height| SurfaceBox {
            x,
            y,
            width,
            height,
        };
        assert_eq!(
            fit_picture((1920, 1080), room(0, 0, 1600, 900)),
            room(0, 0, 1600, 900)
        );
        assert_eq!(
            fit_picture((1920, 1080), room(0, 0, 1000, 900)),
            room(0, 168, 1000, 563)
        );
        assert_eq!(
            fit_picture((1920, 1080), room(10, 20, 2000, 900)),
            room(210, 20, 1600, 900)
        );
        assert!(fit_picture((1920, 1080), room(0, 0, 0, 900)).is_empty());
        assert!(fit_picture((0, 1080), room(0, 0, 100, 100)).is_empty());
    }

    #[test]
    fn an_instant_maps_onto_the_monotonic_clock() {
        let before = monotonic_now_ns();
        let at = crate::timing::Instant::now();
        let mapped = instant_to_monotonic_ns(at);
        let after = monotonic_now_ns();
        assert!(
            mapped + 1_000_000 >= before && mapped <= after,
            "{before} {mapped} {after}"
        );
    }
}
