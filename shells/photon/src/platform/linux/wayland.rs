//! The Linux backend's own Wayland client handle on GPUI's window: a second wayland-client
//! connection on GPUI's `wl_display` (`Backend::from_foreign_display`, with its own event queue),
//! for what GPUI's Linux platform does not do itself. Today that is the video surface
//! ([`super::video_host`]); game input (a `wl_pointer`/`wl_keyboard` from the seat, pointer
//! constraints, relative pointer) is meant to bind its globals here too.
//!
//! **How to reach it.** `linux_app.rs` makes one per window ([`WaylandClient::attach`]) and hands
//! it to the [`super::Video`] it builds; [`super::Video::wayland`] gives it back. A unit that needs
//! more of the protocol takes [`WaylandClient::connection`], makes its own queue on it
//! (`Connection::new_event_queue`, with its own state type), and binds what it needs from
//! [`WaylandClient::globals`] with that queue's handle. GPUI's event loop reads the socket for
//! every queue; each queue is dispatched by whoever owns it (this one at each placement).
//!
//! The pointers come from GPUI's window (`raw_window_handle`). They are GPUI's and stay valid for
//! the window's life: every object made here is destroyed before the window goes (the view drops
//! its video host first, `linux_app.rs`).

use std::cell::RefCell;
use std::ffi::c_void;

use gpui::Window;
use raw_window_handle::{HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle};
use wayland_backend::client::{Backend, ObjectId};
use wayland_client::globals::{registry_queue_init, GlobalList, GlobalListContents};
use wayland_client::protocol::wl_registry::{self, WlRegistry};
use wayland_client::protocol::wl_surface::WlSurface;
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle};

/// This backend's connection on GPUI's display, and GPUI's window surface on it.
pub struct WaylandClient {
    conn: Connection,
    globals: GlobalList,
    /// The registry's queue (global announcements), dispatched with [`Self::dispatch`].
    registry: RefCell<EventQueue<RegistryState>>,
    /// GPUI's `wl_display*`.
    display: *mut c_void,
    /// GPUI's window `wl_surface`, as a proxy on this connection.
    window_surface: WlSurface,
}

/// The registry's state: nothing is kept (globals added later are not followed).
pub struct RegistryState;

impl Dispatch<WlRegistry, GlobalListContents> for RegistryState {
    fn event(
        _: &mut Self,
        _: &WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl WaylandClient {
    /// The client on `window`'s display, or why there is none (an X11 session, a window GPUI did
    /// not make on Wayland).
    pub fn attach(window: &Window) -> Result<Self, String> {
        let display = HasDisplayHandle::display_handle(window)
            .map_err(|error| format!("no display handle: {error}"))?
            .as_raw();
        let surface = HasWindowHandle::window_handle(window)
            .map_err(|error| format!("no window handle: {error}"))?
            .as_raw();
        let (RawDisplayHandle::Wayland(display), RawWindowHandle::Wayland(surface)) =
            (display, surface)
        else {
            return Err("the window is not a Wayland window (an X11 session?)".into());
        };
        let display = display.display.as_ptr();
        // SAFETY: GPUI's live `wl_display*`, valid for the window's life, which outlives this
        // client (module docs).
        let backend = unsafe { Backend::from_foreign_display(display.cast()) };
        let conn = Connection::from_backend(backend);
        let (globals, queue) = registry_queue_init::<RegistryState>(&conn)
            .map_err(|error| format!("the Wayland registry: {error}"))?;
        // SAFETY: GPUI's live window `wl_surface*` on that display.
        let id =
            unsafe { ObjectId::from_ptr(WlSurface::interface(), surface.surface.as_ptr().cast()) }
                .map_err(|_| "GPUI's window surface is not a valid wl_surface".to_owned())?;
        let window_surface = WlSurface::from_id(&conn, id)
            .map_err(|_| "GPUI's window surface is not a valid wl_surface".to_owned())?;
        Ok(WaylandClient {
            conn,
            globals,
            registry: RefCell::new(queue),
            display,
            window_surface,
        })
    }

    /// Drain the registry's queue (so it never grows), and send what is buffered.
    pub fn dispatch(&self) {
        if let Ok(mut queue) = self.registry.try_borrow_mut() {
            let _ = queue.dispatch_pending(&mut RegistryState);
        }
        let _ = self.conn.flush();
    }

    /// The connection on GPUI's display.
    pub fn connection(&self) -> &Connection {
        &self.conn
    }

    /// The compositor's globals, as listed at attach.
    pub fn globals(&self) -> &GlobalList {
        &self.globals
    }

    /// GPUI's `wl_display*`, for core's own connection on the same display.
    pub fn display_ptr(&self) -> *mut c_void {
        self.display
    }

    /// GPUI's window surface.
    pub fn window_surface(&self) -> &WlSurface {
        &self.window_surface
    }
}
