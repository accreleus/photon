//! A second Wayland client handle on GPUI's own `wl_display` (`Backend::from_foreign_display`),
//! with its own event queue. It does two things GPUI does not:
//!
//! - mode A: a `wl_subsurface` placed **below** GPUI's surface, fed the decoder's DMABufs through
//!   `zwp_linux_dmabuf_v1` and scaled by `wp_viewport`. GPUI clears to transparent where the video
//!   is, so the compositor shows the subsurface through the hole; the HUD stays GPUI's, above it.
//! - every mode: `wp_presentation` feedback, so a frame's latency runs to the compositor's
//!   on-screen time. For modes B and C the feedback is requested on GPUI's surface just before
//!   GPUI commits the frame that carries the video.

use std::collections::HashMap;
use std::os::fd::BorrowedFd;
use std::sync::Arc;

use anyhow::{anyhow, Context as _};
use parking_lot::Mutex;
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
    zwp_linux_dmabuf_v1::ZwpLinuxDmabufV1,
};
use wayland_protocols::wp::presentation_time::client::{
    wp_presentation::{self, WpPresentation},
    wp_presentation_feedback::{self, WpPresentationFeedback},
};
use wayland_protocols::wp::viewporter::client::{
    wp_viewport::WpViewport, wp_viewporter::WpViewporter,
};

use crate::pipeline::dma_frame;
use crate::stats::Stats;

pub struct State {
    stats: Arc<Stats>,
    /// Samples whose DMABuf the compositor may still read, by inode; dropped on `release`.
    held: Arc<Mutex<HashMap<u64, gst::Sample>>>,
    clock_id: Option<u32>,
}

/// Per-feedback data: when the frame it reports on left the decoder.
pub struct FeedbackData {
    decoded_ns: u64,
}

pub struct BufferData {
    inode: u64,
}

pub struct Wl {
    conn: Connection,
    queue: Mutex<EventQueue<State>>,
    state: Mutex<State>,
    qh: QueueHandle<State>,
    compositor: WlCompositor,
    subcompositor: WlSubcompositor,
    viewporter: WpViewporter,
    presentation: WpPresentation,
    dmabuf: Option<ZwpLinuxDmabufV1>,
    parent: WlSurface,
    held: Arc<Mutex<HashMap<u64, gst::Sample>>>,
}

// SAFETY: every member is a thread-safe wayland-client handle or behind a mutex.
unsafe impl Send for Wl {}
unsafe impl Sync for Wl {}

impl Wl {
    /// # Safety
    /// `display` and `surface` must be GPUI's live `wl_display` and `wl_surface` pointers, valid
    /// for as long as the returned value is.
    pub unsafe fn new(
        display: *mut std::ffi::c_void,
        surface: *mut std::ffi::c_void,
        stats: Arc<Stats>,
    ) -> anyhow::Result<Self> {
        let backend = Backend::from_foreign_display(display.cast());
        let conn = Connection::from_backend(backend);
        let (globals, mut queue) = registry_queue_init::<State>(&conn).context("registry")?;
        let qh = queue.handle();
        let compositor: WlCompositor = globals.bind(&qh, 4..=6, ()).context("wl_compositor")?;
        let subcompositor: WlSubcompositor =
            globals.bind(&qh, 1..=1, ()).context("wl_subcompositor")?;
        let viewporter: WpViewporter = globals.bind(&qh, 1..=1, ()).context("wp_viewporter")?;
        let presentation: WpPresentation =
            globals.bind(&qh, 1..=2, ()).context("wp_presentation")?;
        let dmabuf: Option<ZwpLinuxDmabufV1> = globals.bind(&qh, 3..=4, ()).ok();
        let parent_id = ObjectId::from_ptr(WlSurface::interface(), surface.cast())
            .map_err(|_| anyhow!("GPUI's wl_surface is not a valid proxy"))?;
        let parent = WlSurface::from_id(&conn, parent_id).context("parent surface")?;
        let held = Arc::new(Mutex::new(HashMap::new()));
        let mut state = State {
            stats,
            held: held.clone(),
            clock_id: None,
        };
        queue.roundtrip(&mut state).context("roundtrip")?;
        if state.clock_id != Some(libc::CLOCK_MONOTONIC as u32) {
            return Err(anyhow!(
                "presentation clock is {:?}, not CLOCK_MONOTONIC",
                state.clock_id
            ));
        }
        Ok(Self {
            conn,
            queue: Mutex::new(queue),
            state: Mutex::new(state),
            qh,
            compositor,
            subcompositor,
            viewporter,
            presentation,
            dmabuf,
            parent,
            held,
        })
    }

    /// Dispatch whatever events GPUI's reads have queued for us (feedback, releases).
    pub fn dispatch(&self) {
        let mut queue = self.queue.lock();
        let mut state = self.state.lock();
        let _ = queue.dispatch_pending(&mut state);
        let _ = self.conn.flush();
    }

    /// Ask for presentation feedback on GPUI's next commit (modes B and C).
    pub fn feedback_on_parent(&self, decoded_ns: u64) {
        self.presentation
            .feedback(&self.parent, &self.qh, FeedbackData { decoded_ns });
        let _ = self.conn.flush();
    }

    /// Mode A's video subsurface, below GPUI's surface, input-transparent.
    pub fn video_subsurface(self: &Arc<Self>) -> anyhow::Result<Arc<VideoSubsurface>> {
        let dmabuf = self
            .dmabuf
            .clone()
            .context("compositor has no zwp_linux_dmabuf_v1 v3+")?;
        let surface = self.compositor.create_surface(&self.qh, ());
        let subsurface = self
            .subcompositor
            .get_subsurface(&surface, &self.parent, &self.qh, ());
        subsurface.place_below(&self.parent);
        subsurface.set_desync();
        let region = self.compositor.create_region(&self.qh, ());
        surface.set_input_region(Some(&region));
        region.destroy();
        let viewport = self.viewporter.get_viewport(&surface, &self.qh, ());
        let _ = self.conn.flush();
        Ok(Arc::new(VideoSubsurface {
            wl: self.clone(),
            dmabuf,
            surface,
            subsurface,
            viewport,
            buffers: Mutex::new(HashMap::new()),
            placed: Mutex::new(None),
        }))
    }
}

pub struct VideoSubsurface {
    wl: Arc<Wl>,
    dmabuf: ZwpLinuxDmabufV1,
    surface: WlSurface,
    subsurface: WlSubsurface,
    viewport: WpViewport,
    /// One imported `wl_buffer` per pooled decoder surface (by inode): the compositor imports a
    /// DMABuf once, not per frame.
    buffers: Mutex<HashMap<u64, WlBuffer>>,
    placed: Mutex<Option<(i32, i32, i32, i32)>>,
}

impl VideoSubsurface {
    /// Put the picture at `(x, y, w, h)` in GPUI's surface coordinates (logical pixels). The
    /// position applies at GPUI's next commit, the size at ours.
    pub fn place(&self, x: i32, y: i32, w: i32, h: i32) {
        let mut placed = self.placed.lock();
        if *placed == Some((x, y, w, h)) || w <= 0 || h <= 0 {
            return;
        }
        *placed = Some((x, y, w, h));
        self.subsurface.set_position(x, y);
        self.viewport.set_destination(w, h);
        // Commit our own state now so the size does not wait for the next video frame.
        self.surface.commit();
        let _ = self.wl.conn.flush();
    }

    /// Attach a decoded frame and commit at once (from the streaming thread): the compositor
    /// shows the newest commit at its next refresh, and reports the older one `discarded`.
    pub fn present(&self, sample: gst::Sample, decoded_ns: u64) -> anyhow::Result<()> {
        let frame = dma_frame(&sample)?;
        let mut buffers = self.buffers.lock();
        let buffer = match buffers.get(&frame.inode) {
            Some(buffer) => buffer.clone(),
            None => {
                let params = self.dmabuf.create_params(&self.wl.qh, ());
                for (i, plane) in frame.planes.iter().enumerate() {
                    // SAFETY: the fd belongs to a buffer the sample keeps alive; wayland-client
                    // dups it into the request.
                    let fd = unsafe { BorrowedFd::borrow_raw(plane.fd) };
                    params.add(
                        fd,
                        i as u32,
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
                    &self.wl.qh,
                    BufferData { inode: frame.inode },
                );
                params.destroy();
                buffers.insert(frame.inode, buffer.clone());
                buffer
            }
        };
        drop(buffers);
        self.wl.held.lock().insert(frame.inode, sample);
        self.surface.attach(Some(&buffer), 0, 0);
        self.surface.damage_buffer(0, 0, i32::MAX, i32::MAX);
        self.wl
            .presentation
            .feedback(&self.surface, &self.wl.qh, FeedbackData { decoded_ns });
        self.surface.commit();
        self.wl.conn.flush().context("flush")?;
        self.wl.state.lock().stats.mark_submitted(decoded_ns);
        Ok(())
    }
}

impl Drop for VideoSubsurface {
    fn drop(&mut self) {
        self.viewport.destroy();
        self.subsurface.destroy();
        self.surface.destroy();
        let _ = self.wl.conn.flush();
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
                let secs = ((tv_sec_hi as u64) << 32) | tv_sec_lo as u64;
                let ns = secs * 1_000_000_000 + tv_nsec as u64;
                state.stats.mark_presented(data.decoded_ns, ns, refresh);
            }
            wp_presentation_feedback::Event::Discarded => state.stats.mark_discarded(),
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
            state.held.lock().remove(&data.inode);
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
delegate_noop!(State: ignore ZwpLinuxDmabufV1);
delegate_noop!(State: ignore ZwpLinuxBufferParamsV1);
