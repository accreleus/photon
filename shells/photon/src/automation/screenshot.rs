//! A PNG of one of this app's windows, as the window server composites it: GPUI's view and the
//! `CAMetalLayer` video view below it together (`CGWindowListCreateImage` with the window's
//! number, then ImageIO). `CGWindowListCreateImage` is deprecated in favour of ScreenCaptureKit,
//! but it is synchronous, needs no async capture session, and is still exported; this is a debug
//! tool, never in a release build.

use std::ffi::c_void;
use std::path::Path;

use core_foundation::base::TCFType as _;
use core_foundation::string::CFString;
use core_foundation::url::CFURL;

#[repr(C)]
#[derive(Clone, Copy)]
struct CGPoint {
    x: f64,
    y: f64,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct CGSize {
    width: f64,
    height: f64,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct CGRect {
    origin: CGPoint,
    size: CGSize,
}

/// `kCGWindowListOptionIncludingWindow`: only the window named.
const INCLUDING_WINDOW: u32 = 1 << 3;
/// `kCGWindowImageBoundsIgnoreFraming | kCGWindowImageBestResolution`: the window's own bounds
/// (no shadow), at the backing scale.
const IMAGE_OPTIONS: u32 = (1 << 0) | (1 << 3);

#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    fn CGWindowListCreateImage(
        screen_bounds: CGRect,
        list_option: u32,
        window_id: u32,
        image_option: u32,
    ) -> *const c_void;
    fn CGImageGetWidth(image: *const c_void) -> usize;
    fn CGImageGetHeight(image: *const c_void) -> usize;
    fn CGImageRelease(image: *const c_void);
}

#[link(name = "ImageIO", kind = "framework")]
extern "C" {
    fn CGImageDestinationCreateWithURL(
        url: *const c_void,
        kind: *const c_void,
        count: usize,
        options: *const c_void,
    ) -> *const c_void;
    fn CGImageDestinationAddImage(
        destination: *const c_void,
        image: *const c_void,
        properties: *const c_void,
    );
    fn CGImageDestinationFinalize(destination: *const c_void) -> bool;
}

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    fn CFRelease(object: *const c_void);
}

/// Capture window `number` (`NSWindow.windowNumber`) to a PNG at `path`; its size in pixels.
pub fn capture_window(number: isize, path: &Path) -> Result<(u32, u32), String> {
    refuse_symlink(path)?;
    let window = u32::try_from(number).map_err(|_| format!("bad window number {number}"))?;
    // `CGRectNull`: the window's own bounds.
    let null = CGRect {
        origin: CGPoint {
            x: f64::INFINITY,
            y: f64::INFINITY,
        },
        size: CGSize {
            width: 0.0,
            height: 0.0,
        },
    };
    // SAFETY: plain C call; the result is a +1 `CGImageRef` or null.
    let image = unsafe { CGWindowListCreateImage(null, INCLUDING_WINDOW, window, IMAGE_OPTIONS) };
    if image.is_null() {
        return Err(format!(
            "CGWindowListCreateImage returned no image for window {window}"
        ));
    }
    let result = write_png(image, path);
    // SAFETY: `image` is the +1 reference created above, released once.
    unsafe { CGImageRelease(image) };
    result
}

/// A PNG is never written through a symlink: ImageIO would follow it, and the link could point
/// anywhere this user can write.
pub fn refuse_symlink(path: &Path) -> Result<(), String> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => Err(format!(
            "{} is a symlink; a screenshot is not written through one",
            path.display()
        )),
        _ => Ok(()),
    }
}

fn write_png(image: *const c_void, path: &Path) -> Result<(u32, u32), String> {
    // SAFETY: `image` is a live `CGImageRef`.
    let (width, height) = unsafe { (CGImageGetWidth(image), CGImageGetHeight(image)) };
    if width == 0 || height == 0 {
        return Err("the window image is empty (is the window on screen?)".into());
    }
    let url = CFURL::from_path(path, false)
        .ok_or_else(|| format!("{} is not a usable path", path.display()))?;
    let png = CFString::from_static_string("public.png");
    // SAFETY: both references are live for the call; the destination is +1 or null.
    let destination = unsafe {
        CGImageDestinationCreateWithURL(
            url.as_concrete_TypeRef().cast(),
            png.as_concrete_TypeRef().cast(),
            1,
            std::ptr::null(),
        )
    };
    if destination.is_null() {
        return Err(format!("cannot write a PNG at {}", path.display()));
    }
    // SAFETY: `destination` and `image` are live; the destination is released once.
    let written = unsafe {
        CGImageDestinationAddImage(destination, image, std::ptr::null());
        let written = CGImageDestinationFinalize(destination);
        CFRelease(destination);
        written
    };
    if !written {
        return Err(format!("writing {} failed", path.display()));
    }
    Ok((
        u32::try_from(width).unwrap_or(u32::MAX),
        u32::try_from(height).unwrap_or(u32::MAX),
    ))
}
