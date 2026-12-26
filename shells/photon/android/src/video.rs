//! The Java host's video views (`GpuiVideoLayer`, through `gpui_android`'s `video_surface`) as the
//! platform backend asks for them (`photon::platform::android::Video`).

use std::ffi::c_void;
use std::ptr::NonNull;
use std::rc::Rc;

use android_activity::ndk::native_window::NativeWindow;
use gpui_android::android::video_surface;
use photon::platform::android::{self as platform, HeldWindow, PxBox, VideoView};

struct JavaViews;

impl VideoView for JavaViews {
    fn place(&self, view: u64, at: PxBox) {
        video_surface::place(view, at.left, at.top, at.width, at.height);
    }

    fn hide(&self, view: u64) {
        video_surface::hide(view);
    }

    fn remove(&self, view: u64) {
        video_surface::remove(view);
    }
}

/// What becomes of the views' surfaces, passed on to the backend. On the UI thread.
struct Surfaces;

impl video_surface::VideoSurfaceEvents for Surfaces {
    fn created(&self, view: u64, window: NativeWindow) {
        platform::surface_created(view, held(window));
    }

    fn changed(&self, view: u64, width: i32, height: i32) {
        platform::surface_changed(view, width, height);
    }

    fn destroyed(&self, view: u64) {
        platform::surface_destroyed(view);
    }
}

/// `window`'s reference, handed to the backend.
fn held(window: NativeWindow) -> HeldWindow {
    unsafe fn release(window: NonNull<c_void>) {
        // SAFETY: the reference `held` kept back, released once (`HeldWindow`'s contract).
        drop(unsafe { NativeWindow::from_ptr(window.cast()) });
    }
    let pointer = window.ptr().cast();
    std::mem::forget(window);
    // SAFETY: `window` held one reference, which now belongs to the `HeldWindow`; releasing one is
    // an atomic decrement, from any thread.
    unsafe { HeldWindow::new(pointer, release) }
}

/// The host's video views, and their surfaces' events on their way to the backend.
pub fn views() -> Rc<dyn VideoView> {
    video_surface::set_events(Box::new(Surfaces));
    Rc::new(JavaViews)
}
