//! Video surfaces behind GPUI's window (Photon, A5; `GpuiVideoLayer.java`).
//!
//! The host names a video view by a number of its own and says where it is, in
//! physical pixels of the window's surface: [`place`], [`hide`], [`remove`].
//! They post to the UI thread and return at once, in order; the view follows at
//! its next layout. The surface's life comes back through [`VideoSurfaceEvents`],
//! on the UI thread.
//!
//! For the video to show, the window has to be transparent there: open it with
//! `WindowBackgroundAppearance::Transparent` and paint nothing over the video.

use std::sync::OnceLock;

use gpui_foreign_parent::ffi_boundary;
use jni::objects::JValue;
use jni::sys::{jint, jlong};
use ndk::native_window::NativeWindow;

use super::jni::{JniExt, activity, with_env};

/// What the host is told about its video views' surfaces. Called on the
/// activity's UI thread, which waits for each call: do little, and never wait
/// for GPUI's thread, which may be waiting for the UI thread.
pub trait VideoSurfaceEvents: Send + Sync {
    /// `view` has a surface to produce into.
    fn created(&self, view: u64, window: NativeWindow);
    /// `view`'s surface is now `width` by `height` pixels. Always follows `created`.
    fn changed(&self, view: u64, width: i32, height: i32);
    /// `view`'s surface goes when this returns: nothing may produce into it after.
    fn destroyed(&self, view: u64);
}

static EVENTS: OnceLock<Box<dyn VideoSurfaceEvents>> = OnceLock::new();

/// Says who is told about video surfaces, once per process, before the first
/// [`place`]. Later calls change nothing.
pub fn set_events(events: Box<dyn VideoSurfaceEvents>) {
    if EVENTS.set(events).is_err() {
        log::warn!("video_surface: events are already set");
    }
}

/// Shows `view` at this box, making it when it is new.
pub fn place(view: u64, left: i32, top: i32, width: i32, height: i32) {
    let result = with_env(|env| {
        let activity = activity(env)?;
        env.call_method(
            &activity,
            jni::jni_str!("gpuiVideoPlace"),
            jni::jni_sig!("(JIIII)V"),
            &[
                JValue::Long(view as jlong),
                JValue::Int(left),
                JValue::Int(top),
                JValue::Int(width),
                JValue::Int(height),
            ],
        )
        .e()?;
        Ok(())
    });
    if let Err(error) = result {
        log::warn!("gpuiVideoPlace failed: {error}");
    }
}

/// Hides `view`. Its surface is destroyed; [`place`] makes another.
pub fn hide(view: u64) {
    let result = with_env(|env| {
        let activity = activity(env)?;
        env.call_method(
            &activity,
            jni::jni_str!("gpuiVideoHide"),
            jni::jni_sig!("(J)V"),
            &[JValue::Long(view as jlong)],
        )
        .e()?;
        Ok(())
    });
    if let Err(error) = result {
        log::warn!("gpuiVideoHide failed: {error}");
    }
}

/// Removes `view` for good.
pub fn remove(view: u64) {
    let result = with_env(|env| {
        let activity = activity(env)?;
        env.call_method(
            &activity,
            jni::jni_str!("gpuiVideoRemove"),
            jni::jni_sig!("(J)V"),
            &[JValue::Long(view as jlong)],
        )
        .e()?;
        Ok(())
    });
    if let Err(error) = result {
        log::warn!("gpuiVideoRemove failed: {error}");
    }
}

/// # Safety
///
/// Called by the JVM through JNI with the declared signature: `env` is this
/// call's environment and `surface` is null or a live `android.view.Surface`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn Java_dev_gpui_mobile_GpuiVideoLayer_nativeSurfaceCreated(
    env: *mut std::ffi::c_void,
    _class: *mut std::ffi::c_void,
    view: jlong,
    surface: jni_sys::jobject,
) {
    ffi_boundary((), || {
        let Some(events) = EVENTS.get() else {
            return;
        };
        if env.is_null() || surface.is_null() {
            log::error!("video_surface: created without a surface");
            return;
        }
        // SAFETY: this call's own environment and a live `Surface`;
        // `from_surface` acquires a reference of its own.
        match unsafe { NativeWindow::from_surface(env.cast::<jni_sys::JNIEnv>(), surface) } {
            Some(window) => events.created(view as u64, window),
            None => log::error!("video_surface: the surface has no native window"),
        }
    });
}

/// # Safety
///
/// Called by the JVM through JNI with the declared signature.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn Java_dev_gpui_mobile_GpuiVideoLayer_nativeSurfaceChanged(
    _env: *mut std::ffi::c_void,
    _class: *mut std::ffi::c_void,
    view: jlong,
    width: jint,
    height: jint,
) {
    ffi_boundary((), || {
        if let Some(events) = EVENTS.get() {
            events.changed(view as u64, width, height);
        }
    });
}

/// # Safety
///
/// Called by the JVM through JNI with the declared signature.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn Java_dev_gpui_mobile_GpuiVideoLayer_nativeSurfaceDestroyed(
    _env: *mut std::ffi::c_void,
    _class: *mut std::ffi::c_void,
    view: jlong,
) {
    ffi_boundary((), || {
        if let Some(events) = EVENTS.get() {
            events.destroyed(view as u64);
        }
    });
}
