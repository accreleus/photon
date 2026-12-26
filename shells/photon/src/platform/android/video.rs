//! The video surface on Android: a `SurfaceView` behind GPUI's window, the Android twin of the
//! `CAMetalLayer` view below GPUI's on iOS and of the `wl_subsurface` on Linux
//! (`android/README.md`, "The video surface").
//!
//! The window is translucent and GPUI paints nothing in the session's video region, so the system
//! composes the video there and GPUI's UI (the HUD) over it; GPUI never redraws for video. The
//! view belongs to the Java host, on the activity's UI thread; this side says where it goes
//! ([`VideoView`]), in the layout that places the region, and hears about its surface
//! ([`surface_created`] and the two after it). A move is a message to that thread, so it lands a
//! frame or two after GPUI's own.
//!
//! The engine gets a [`NativeSurface`] that names an [`AndroidSurfaceTarget`], which hands it the
//! `ANativeWindow` whenever there is one. Core's engine (`media-gstreamer-android`) decodes onto it, and
//! so does the debug probe (`android/src/video_probe.rs`).

use std::any::Any;
use std::cell::{Cell, RefCell};
use std::ffi::{c_long, c_void};
use std::ptr::NonNull;
use std::rc::Rc;
use std::sync::Arc;

use quasar_client_core::media_candidate::NativeSurface;
pub use quasar_client_core::media_candidate::{AndroidSurfaceTarget, HeldWindow, Lease};
use quasar_client_core::timing::{Duration, Instant};

use crate::model::{Rect, VideoSurface};
use crate::wake::Wake;

pub use super::super::android_video::PxBox;
use super::super::android_video::{Pacer, Placement};

/// The host's video views, each named by its target's handle. Every call returns at once and is
/// carried out on the UI thread, in order.
pub trait VideoView {
    /// Show `view` here, making it when it is new; it replaces any other.
    fn place(&self, view: u64, at: PxBox);
    /// Hide `view`: its surface is destroyed until it is placed again.
    fn hide(&self, view: u64);
    /// Remove `view` for good.
    fn remove(&self, view: u64);
}

/// The host's video view as the model's video surface.
pub struct Video {
    view: Rc<dyn VideoView>,
    target: RefCell<Arc<AndroidSurfaceTarget>>,
    placement: RefCell<Placement>,
    foreground: gpui::ForegroundExecutor,
    background: gpui::BackgroundExecutor,
}

impl Video {
    pub fn new(cx: &gpui::App, view: Rc<dyn VideoView>) -> Self {
        Video {
            view,
            target: RefCell::new(AndroidSurfaceTarget::new()),
            placement: RefCell::default(),
            foreground: cx.foreground_executor().clone(),
            background: cx.background_executor().clone(),
        }
    }
}

impl VideoSurface for Video {
    fn set_visible(&self, visible: bool) {
        // Shown by being placed.
        if !visible && self.placement.borrow_mut().hide() {
            let target = self.target.borrow();
            // First: the surface goes because of this.
            target.set_shown(false);
            self.view.hide(target.handle());
        }
    }

    fn show_at(&self, rect: Rect, scale: f64) -> Option<NativeSurface> {
        let target = self.target.borrow();
        let shown = self
            .placement
            .borrow_mut()
            .show(rect, scale, target.picture());
        if let Some(at) = shown.place {
            self.view.place(target.handle(), at);
            target.set_shown(true);
        }
        let (width, height) = shown.surface?;
        Some(target.native_surface(width, height))
    }

    fn fit_picture(&self, region: Rect, fitted: Rect) {
        let target = self.target.borrow();
        let moved = self
            .placement
            .borrow_mut()
            .fit(region, fitted, target.picture());
        if let Some(at) = moved {
            self.view.place(target.handle(), at);
            target.set_shown(true);
        }
    }

    fn forget_placement(&self) -> bool {
        self.placement.borrow_mut().forget();
        true
    }

    /// A new view for the next player. The old one goes at once, so the replaced player's engine
    /// draws nowhere while it winds down; its target stays valid for as long as anyone holds it.
    fn replace_layer(&self) -> Box<dyn Any> {
        let old = self.target.replace(AndroidSurfaceTarget::new());
        self.placement.replace(Placement::default());
        old.retire();
        self.view.remove(old.handle());
        Box::new(old)
    }

    /// `tick` on the display's own refreshes, thinned to `fps`, until the handle is dropped. None
    /// while the app is off screen (`android_lifecycle::Foreground`).
    fn display_link(&self, fps: f32, tick: Box<dyn Fn()>) -> Box<dyn Any> {
        let wake = Wake::default();
        let link = Refreshes::start(fps, wake.clone());
        if link.is_none() {
            crate::log_line!(
                "photon: no choreographer on this thread; the display link is a timer"
            );
        }
        let period = Duration::from_secs_f32(1.0 / fps.max(1.0));
        let timer = link.is_none().then(|| self.background.clone());
        let posted = link.as_ref().map(|link| Rc::downgrade(&link.0));
        let task = self.foreground.spawn(async move {
            loop {
                match &timer {
                    Some(background) => background.timer(period).await,
                    None => wake.raised().await,
                }
                super::foreground().until_on_screen().await;
                if let Some(posted) = posted.as_ref().and_then(std::rc::Weak::upgrade) {
                    resume(posted);
                }
                tick();
            }
        });
        Box::new((link, task))
    }
}

impl Drop for Video {
    fn drop(&mut self) {
        let target = self.target.borrow();
        target.retire();
        self.view.remove(target.handle());
    }
}

// --- the surface's life, from the UI thread -----------------------------------------------------

/// How long the UI thread waits for an engine to let go of a surface that is going. Long enough
/// for a decoder to stop between two frames, far below the 5 s after which Android calls the app
/// hung.
const LET_GO: Duration = Duration::from_millis(500);

/// `view` has a surface (`surfaceCreated`).
pub fn surface_created(view: u64, window: HeldWindow) {
    match AndroidSurfaceTarget::resolve(view) {
        Some(target) => {
            crate::log_line!("photon: video surface {view} created");
            target.surface_created(window);
        }
        None => crate::log_line!("photon: video surface {view} created for nobody"),
    }
}

/// `view`'s surface has this size (`surfaceChanged`). A decoder's buffers are scaled to the view
/// whatever its size, so nobody else needs to know.
pub fn surface_changed(view: u64, width: i32, height: i32) {
    crate::log_line!("photon: video surface {view} is {width}x{height}");
}

/// `view`'s surface goes when this returns (`surfaceDestroyed`).
pub fn surface_destroyed(view: u64) {
    let started = Instant::now();
    let let_go =
        AndroidSurfaceTarget::resolve(view).is_none_or(|target| target.surface_destroyed(LET_GO));
    let waited = started.elapsed().as_millis();
    if let_go {
        crate::log_line!("photon: video surface {view} destroyed (let go in {waited} ms)");
    } else {
        crate::log_line!(
            "photon: WARNING: video surface {view} destroyed with its producer still on it \
             (waited {waited} ms)"
        );
    }
}

// --- the display's refreshes --------------------------------------------------------------------

// NDK, API 24. `AChoreographer_postFrameCallback64` is API 29 and says the same on a 64-bit
// device, where `long` has 64 bits; the APK has no other.
#[link(name = "android")]
extern "C" {
    fn AChoreographer_getInstance() -> *mut c_void;
    fn AChoreographer_postFrameCallback(
        choreographer: *mut c_void,
        callback: extern "C" fn(c_long, *mut c_void),
        data: *mut c_void,
    );
}

/// Raises a [`Wake`] on the display's refreshes until dropped. GPUI's thread only: its looper runs
/// the callback, inside the event loop's poll, where nothing of GPUI's may run; the wake brings
/// the tick out of there.
struct Refreshes(Rc<Posted>);

/// What the pending callback holds a reference on.
struct Posted {
    choreographer: NonNull<c_void>,
    running: Cell<bool>,
    /// The app went off screen, and no callback is pending ([`resume`]).
    parked: Cell<bool>,
    pacer: RefCell<Pacer>,
    wake: Wake,
}

impl Refreshes {
    fn start(fps: f32, wake: Wake) -> Option<Self> {
        // SAFETY: no arguments; null on a thread without a looper.
        let choreographer = NonNull::new(unsafe { AChoreographer_getInstance() })?;
        let posted = Rc::new(Posted {
            choreographer,
            running: Cell::new(true),
            parked: Cell::new(false),
            pacer: RefCell::new(Pacer::new(fps)),
            wake,
        });
        post(Rc::clone(&posted));
        Some(Refreshes(posted))
    }
}

impl Drop for Refreshes {
    /// A posted callback cannot be taken back: the last one sees this and posts no other.
    fn drop(&mut self) {
        self.0.running.set(false);
    }
}

fn post(posted: Rc<Posted>) {
    let choreographer = posted.choreographer.as_ptr();
    // SAFETY: this thread's choreographer; `refreshed` takes back the reference handed over here,
    // once, on this thread.
    unsafe {
        AChoreographer_postFrameCallback(choreographer, refreshed, Rc::into_raw(posted) as *mut _);
    }
}

/// Ask for the display's refreshes again after the app was off screen.
fn resume(posted: Rc<Posted>) {
    if posted.parked.replace(false) && posted.running.get() {
        post(posted);
    }
}

extern "C" fn refreshed(time_ns: c_long, data: *mut c_void) {
    // SAFETY: `post` handed over exactly this reference, on this thread.
    let posted = unsafe { Rc::from_raw(data as *const Posted) };
    if !posted.running.get() {
        return;
    }
    if !super::foreground().on_screen() {
        // One more wake, for whoever ticks to wait for the app to be back.
        posted.parked.set(true);
        posted.wake.raise();
        return;
    }
    if posted.pacer.borrow_mut().due(time_ns) {
        posted.wake.raise();
    }
    post(posted);
}
