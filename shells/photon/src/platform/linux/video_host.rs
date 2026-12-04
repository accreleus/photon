//! The video region on Linux: a `wl_subsurface` of GPUI's window surface, **below** it
//! (`docs/spec/linux-video-spike.md`, path A), the Linux twin of macOS's `CAMetalLayer` in an
//! `NSView` below GPUI's view.
//!
//! The subsurface (the *letterbox*) is made on this backend's own connection on GPUI's display
//! ([`super::wayland::WaylandClient`]): placed below its parent, desynchronised, with an empty
//! input region (so every pointer event stays GPUI's), filled with one black `wl_shm` pixel and
//! scaled by `wp_viewport` to the session's video region. GPUI's window is transparent and paints
//! nothing in that region, so the compositor shows the letterbox there and GPUI's UI (the HUD)
//! over it.
//!
//! Core's engine presents the picture: it is handed the letterbox as a
//! [`WaylandSurfaceTarget`] (`NativeSurface::wayland`), opens its own connection on the same
//! display, and puts each decoded dmabuf on a subsurface of the letterbox, fitted into the room
//! the HUD leaves ([`VideoHost::fit_picture`] writes it into the target). GPUI never redraws for
//! video.
//!
//! **Geometry.** The letterbox's position is set in the layout that places the region; it
//! applies at GPUI's commit of that frame (a subsurface's position is its parent's state). Its
//! size is committed on the letterbox at once. A resize lags by at most one frame.
//!
//! **One target per player**, as macOS has one layer per player: a replaced player's engine may
//! still present while its worker winds down, so [`VideoHost::replace_layer`] hides the current
//! letterbox and hands it back ([`Retired`]) for the caller to keep until that worker has
//! finished. Dropping it retires its target (under the target's gate, so no engine commit is in
//! flight) and only then destroys the surface: a commit to a destroyed surface would kill the
//! whole connection, the UI's included. The order is the engine's pipeline, then the subsurface,
//! then the window.

use std::os::fd::{AsFd, FromRawFd};
use std::rc::Rc;
use std::sync::Arc;

use quasar_client_core::media_candidate::{NativeSurface, SurfaceBox, WaylandSurfaceTarget};
use wayland_client::protocol::{
    wl_buffer::WlBuffer,
    wl_compositor::WlCompositor,
    wl_region::WlRegion,
    wl_shm::{self, WlShm},
    wl_shm_pool::WlShmPool,
    wl_subcompositor::WlSubcompositor,
    wl_subsurface::WlSubsurface,
    wl_surface::WlSurface,
};
use wayland_client::{delegate_noop, Connection, EventQueue, Proxy, QueueHandle};
use wayland_protocols::wp::viewporter::client::{
    wp_viewport::WpViewport, wp_viewporter::WpViewporter,
};

use super::wayland::WaylandClient;
use crate::model::Rect;

/// The video host's queue state: nothing it makes sends an event it needs.
pub struct HostState;

delegate_noop!(HostState: ignore WlCompositor);
delegate_noop!(HostState: ignore WlSubcompositor);
delegate_noop!(HostState: ignore WlSurface);
delegate_noop!(HostState: ignore WlSubsurface);
delegate_noop!(HostState: ignore WlRegion);
delegate_noop!(HostState: ignore WlShm);
delegate_noop!(HostState: ignore WlShmPool);
delegate_noop!(HostState: ignore WlBuffer);
delegate_noop!(HostState: ignore WpViewporter);
delegate_noop!(HostState: ignore WpViewport);

/// A box in logical pixels, rounded the way the region is laid out.
fn logical_box(rect: Rect) -> SurfaceBox {
    let x = rect.x.round() as i32;
    let y = rect.y.round() as i32;
    SurfaceBox {
        x,
        y,
        width: (rect.x + rect.width).round() as i32 - x,
        height: (rect.y + rect.height).round() as i32 - y,
    }
}

/// The backing size of `rect` at `scale`, as the engine is told it (`NativeSurface`).
pub fn backing_px(rect: Rect, scale: f64) -> (u32, u32) {
    let px = |points: f64| ((points * scale).round().max(1.0)) as u32;
    (px(rect.width), px(rect.height))
}

/// `fitted` (window points) relative to `region`, in the letterbox's logical pixels; `None` when
/// it is the whole region.
pub fn picture_room(region: Rect, fitted: Rect) -> Option<SurfaceBox> {
    let region_box = logical_box(region);
    let fitted_box = logical_box(fitted);
    if fitted_box == region_box {
        return None;
    }
    Some(SurfaceBox {
        x: fitted_box.x - region_box.x,
        y: fitted_box.y - region_box.y,
        width: fitted_box.width,
        height: fitted_box.height,
    })
}

/// One letterbox subsurface and the target core is given for it.
struct Letterbox {
    conn: Connection,
    surface: WlSurface,
    subsurface: WlSubsurface,
    viewport: WpViewport,
    target: Arc<WaylandSurfaceTarget>,
    black: WlBuffer,
    mapped: bool,
}

impl Letterbox {
    /// Show the letterbox at `at` (GPUI's surface coordinates, logical pixels).
    fn show(&mut self, at: SurfaceBox) {
        if at.is_empty() {
            return;
        }
        let mut gate = self.target.lock();
        if !gate.is_live() {
            return;
        }
        self.subsurface.set_position(at.x, at.y);
        self.viewport.set_destination(at.width, at.height);
        if !self.mapped {
            self.surface.attach(Some(&self.black), 0, 0);
            self.surface.damage_buffer(0, 0, 1, 1);
            self.mapped = true;
        }
        // The size at once; the position at GPUI's next commit (this frame's).
        self.surface.commit();
        gate.set_region(at.width, at.height);
        let _ = self.conn.flush();
    }

    /// Unmap it (and with it the engine's picture, its child).
    fn hide(&mut self) {
        if !self.mapped {
            return;
        }
        let gate = self.target.lock();
        if gate.is_live() {
            self.surface.attach(None, 0, 0);
            self.surface.commit();
            let _ = self.conn.flush();
        }
        self.mapped = false;
    }

    fn set_picture(&self, room: Option<SurfaceBox>) {
        self.target.lock().set_picture(room);
    }
}

impl Drop for Letterbox {
    /// Retire the target (waiting out an engine commit in flight), then destroy the surface.
    fn drop(&mut self) {
        let mut gate = self.target.lock();
        gate.retire();
        self.viewport.destroy();
        self.subsurface.destroy();
        self.surface.destroy();
        let _ = self.conn.flush();
        drop(gate);
    }
}

/// A replaced player's letterbox, hidden, kept until that player's worker has finished
/// ([`VideoHost::replace_layer`]). Dropping it destroys the surface.
pub struct Retired {
    _letterbox: Letterbox,
}

/// The video subsurface and what it needs, owned by the shell for the life of the window.
pub struct VideoHost {
    client: Rc<WaylandClient>,
    queue: EventQueue<HostState>,
    qh: QueueHandle<HostState>,
    compositor: WlCompositor,
    subcompositor: WlSubcompositor,
    viewporter: WpViewporter,
    /// One black pixel, shared by every letterbox (the compositor scales it).
    black: WlBuffer,
    letterbox: Letterbox,
    /// Last placement applied: GPUI window points and scale.
    placed: Option<(Rect, f64)>,
    /// The backing size last reported (re-reported after [`Self::forget_placement`]).
    reported: Option<(u32, u32)>,
    /// The debug-only local file on the letterbox (`PHOTON_DEV_LOCAL_VIDEO`, offline stack).
    #[cfg(all(debug_assertions, feature = "fake-engine"))]
    local: dev::LocalVideo,
}

impl VideoHost {
    /// The video host on `client`'s window.
    pub fn new(client: Rc<WaylandClient>) -> Result<Self, String> {
        let conn = client.connection().clone();
        let queue = conn.new_event_queue::<HostState>();
        let qh = queue.handle();
        let globals = client.globals();
        let compositor: WlCompositor = globals
            .bind(&qh, 4..=6, ())
            .map_err(|error| format!("wl_compositor v4+: {error}"))?;
        let subcompositor: WlSubcompositor = globals
            .bind(&qh, 1..=1, ())
            .map_err(|error| format!("wl_subcompositor: {error}"))?;
        let viewporter: WpViewporter = globals
            .bind(&qh, 1..=1, ())
            .map_err(|error| format!("the compositor has no wp_viewporter: {error}"))?;
        let shm: WlShm = globals
            .bind(&qh, 1..=1, ())
            .map_err(|error| format!("wl_shm: {error}"))?;
        // Kept for the window's life (one object; `wl_shm` v1 has no release).
        let black = black_pixel(&shm, &qh)?;
        let letterbox = make_letterbox(
            &client,
            &conn,
            &qh,
            &compositor,
            &subcompositor,
            &viewporter,
            &black,
        );
        let _ = conn.flush();
        Ok(VideoHost {
            client,
            queue,
            qh,
            compositor,
            subcompositor,
            viewporter,
            black,
            letterbox,
            placed: None,
            reported: None,
            #[cfg(all(debug_assertions, feature = "fake-engine"))]
            local: dev::LocalVideo::from_env(),
        })
    }

    /// This backend's connection on the window (for game input, later).
    pub fn wayland(&self) -> &Rc<WaylandClient> {
        &self.client
    }

    fn dispatch(&mut self) {
        let _ = self.queue.dispatch_pending(&mut HostState);
        self.client.dispatch();
    }

    /// Show the letterbox at `rect` (GPUI window points; logical pixels on Wayland) at `scale`.
    /// The native surface when its backing size is new (or after [`Self::forget_placement`]),
    /// `None` when unchanged or empty.
    pub fn show_at(&mut self, rect: Rect, scale: f64) -> Option<NativeSurface> {
        self.dispatch();
        let at = logical_box(rect);
        if at.is_empty() {
            return None;
        }
        if self.placed != Some((rect, scale)) || !self.letterbox.mapped {
            self.placed = Some((rect, scale));
            self.letterbox.show(at);
        }
        let size = backing_px(rect, scale);
        #[cfg(all(debug_assertions, feature = "fake-engine"))]
        self.local.follow(&self.letterbox.target, size);
        if self.reported == Some(size) {
            return None;
        }
        self.reported = Some(size);
        Some(NativeSurface::wayland(
            self.letterbox.target.handle(),
            size.0,
            size.1,
        ))
    }

    /// Fit the picture into `fitted` inside `region` (window points): the engine applies it at
    /// its next present.
    pub fn fit_picture(&self, region: Rect, fitted: Rect) {
        self.letterbox.set_picture(picture_room(region, fitted));
    }

    /// Hide the letterbox (outside a session). GPUI paints opaque over the region then anyway.
    pub fn set_visible(&mut self, visible: bool) {
        if !visible {
            #[cfg(all(debug_assertions, feature = "fake-engine"))]
            self.local.stop();
            self.letterbox.hide();
        }
    }

    /// The next [`Self::show_at`] answers with the surface again.
    pub fn forget_placement(&mut self) {
        self.placed = None;
        self.reported = None;
    }

    /// The window is going: stop the local file (debug) and retire the current target, so no
    /// engine commits to it again (a session still winding down presents nothing more).
    pub fn close(&mut self) {
        #[cfg(all(debug_assertions, feature = "fake-engine"))]
        self.local.stop();
        self.letterbox.target.lock().retire();
    }

    /// A fresh letterbox (and target) for the next player; the current one, hidden, for the caller
    /// to keep until the replaced player's worker has finished.
    pub fn replace_layer(&mut self) -> Retired {
        #[cfg(all(debug_assertions, feature = "fake-engine"))]
        self.local.stop();
        let fresh = make_letterbox(
            &self.client,
            &self.client.connection().clone(),
            &self.qh,
            &self.compositor,
            &self.subcompositor,
            &self.viewporter,
            &self.black,
        );
        let mut old = std::mem::replace(&mut self.letterbox, fresh);
        old.hide();
        self.placed = None;
        self.reported = None;
        Retired { _letterbox: old }
    }
}

impl Drop for VideoHost {
    fn drop(&mut self) {
        #[cfg(all(debug_assertions, feature = "fake-engine"))]
        self.local.stop();
        // The letterbox goes with the host (retired first, `Letterbox::drop`); then the rest.
        self.black.destroy();
        self.viewporter.destroy();
        self.subcompositor.destroy();
        let _ = self.client.connection().flush();
    }
}

fn make_letterbox(
    client: &WaylandClient,
    conn: &Connection,
    qh: &QueueHandle<HostState>,
    compositor: &WlCompositor,
    subcompositor: &WlSubcompositor,
    viewporter: &WpViewporter,
    black: &WlBuffer,
) -> Letterbox {
    let parent = client.window_surface();
    let surface = compositor.create_surface(qh, ());
    let subsurface = subcompositor.get_subsurface(&surface, parent, qh, ());
    subsurface.place_below(parent);
    subsurface.set_desync();
    let region = compositor.create_region(qh, ());
    surface.set_input_region(Some(&region));
    region.destroy();
    let viewport = viewporter.get_viewport(&surface, qh, ());
    surface.commit();
    // SAFETY: GPUI's live display and the surface just made on it; the letterbox retires the
    // target before it destroys the surface (`Letterbox::drop`), and the window outlives it.
    let target =
        unsafe { WaylandSurfaceTarget::new(client.display_ptr(), surface.id().as_ptr().cast()) };
    Letterbox {
        conn: conn.clone(),
        surface,
        subsurface,
        viewport,
        target,
        black: black.clone(),
        mapped: false,
    }
}

/// One opaque pixel of the letterbox colour (`video-letterbox`), as a `wl_shm` buffer.
fn black_pixel(shm: &WlShm, qh: &QueueHandle<HostState>) -> Result<WlBuffer, String> {
    use std::io::Write as _;
    // SAFETY: a plain memfd_create with a NUL-terminated name; the fd is owned by the `File`.
    let file = unsafe {
        let fd = libc::memfd_create(c"photon-letterbox".as_ptr(), libc::MFD_CLOEXEC);
        if fd < 0 {
            return Err("memfd_create for the letterbox pixel failed".into());
        }
        std::fs::File::from_raw_fd(fd)
    };
    let rgba = crate::design::tokens::VIDEO_LETTERBOX;
    let [r, g, b] = [(rgba >> 24) as u8, (rgba >> 16) as u8, (rgba >> 8) as u8];
    // XRGB8888, little-endian: B, G, R, X.
    (&file)
        .write_all(&[b, g, r, 0xff])
        .map_err(|error| format!("the letterbox pixel: {error}"))?;
    let pool = shm.create_pool(file.as_fd(), 4, qh, ());
    let buffer = pool.create_buffer(0, 1, 1, 4, wl_shm::Format::Xrgb8888, qh, ());
    pool.destroy();
    Ok(buffer)
}

/// The offline stack's picture (debug builds with `fake-engine`): the fake engine presents
/// nothing, so `PHOTON_DEV_LOCAL_VIDEO=<file.mp4>` plays a local H.264 file on the letterbox
/// instead, through core's real decoder and present tail (`play_local_file`), for as long as the
/// session's region is shown.
#[cfg(all(debug_assertions, feature = "fake-engine"))]
mod dev {
    use std::sync::Arc;

    use quasar_client_core::media_candidate::{NativeSurface, WaylandSurfaceTarget};
    use quasar_client_core::media_gstreamer::linux::{play_local_file, LocalPlayback};

    #[derive(Default)]
    pub struct LocalVideo {
        file: Option<std::path::PathBuf>,
        /// The handle it plays on, and the playback.
        playing: Option<(u64, LocalPlayback)>,
        failed: bool,
    }

    impl LocalVideo {
        pub fn from_env() -> Self {
            LocalVideo {
                file: std::env::var_os("PHOTON_DEV_LOCAL_VIDEO").map(Into::into),
                ..LocalVideo::default()
            }
        }

        /// Play on `target` once it is shown (once per target; a failure is said once).
        pub fn follow(&mut self, target: &Arc<WaylandSurfaceTarget>, size: (u32, u32)) {
            let Some(file) = self.file.clone() else {
                return;
            };
            if self.failed
                || self
                    .playing
                    .as_ref()
                    .is_some_and(|(handle, _)| *handle == target.handle())
            {
                return;
            }
            self.stop();
            let surface = NativeSurface::wayland(target.handle(), size.0, size.1);
            match play_local_file(&file, surface) {
                Ok(playback) => self.playing = Some((target.handle(), playback)),
                Err(error) => {
                    crate::log_line!(
                        "photon: PHOTON_DEV_LOCAL_VIDEO {} did not play: {error:#}",
                        file.display()
                    );
                    self.failed = true;
                }
            }
        }

        /// Stop the playback (before its letterbox is retired).
        pub fn stop(&mut self) {
            self.playing = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: f64, y: f64, width: f64, height: f64) -> Rect {
        Rect {
            x,
            y,
            width,
            height,
        }
    }

    /// The engine's backing size is the region times the scale, rounded, never zero.
    #[test]
    fn the_backing_size_is_the_region_at_the_scale() {
        assert_eq!(
            backing_px(rect(0.0, 28.0, 1536.0, 836.0), 1.25),
            (1920, 1045)
        );
        assert_eq!(backing_px(rect(0.0, 0.0, 0.2, 10.0), 1.0), (1, 10));
    }

    /// The room the HUD leaves is given relative to the region, and the whole region is no room
    /// at all (the engine fits into the region itself).
    #[test]
    fn the_picture_room_is_relative_to_the_region() {
        let region = rect(0.0, 28.0, 1000.0, 600.0);
        assert_eq!(picture_room(region, region), None);
        assert_eq!(
            picture_room(region, rect(100.0, 78.0, 500.0, 300.5)),
            Some(SurfaceBox {
                x: 100,
                y: 50,
                width: 500,
                height: 301
            })
        );
    }
}
