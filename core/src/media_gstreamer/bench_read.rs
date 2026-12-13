//! Bench mode on the Apple decode path: the top-left crop of each decoded frame's luma, read back
//! for the bench meter ([`crate::bench`]).
//!
//! Called from the appsink callback, on the decode thread, as the frame is handed to the present
//! pacer: off the present path, and only while a tap is set. "Present" for the meter is that
//! hand-off (wall clock), so glass-to-glass here ends at present submission and excludes the wait
//! for the next display refresh and scan-out, as the web client's WebTransport path does.
//!
//! The read is a crop, not a frame: the meter asks for a generous top-left region until it has
//! found the marker and for its bounding box after (about 124 × 80 px at 1080p's cell), and for
//! nothing at all between throttled searches. A VideoToolbox frame is read in place under a
//! read-only base-address lock: plane 0 of NV12 (8-bit) or P010 (10-bit, the high byte), or the
//! B, G and R of a BGRA buffer. The software path's planes are already bytes.

use objc2_core_video::{
    kCVPixelFormatType_32BGRA, kCVPixelFormatType_420YpCbCr10BiPlanarFullRange,
    kCVPixelFormatType_420YpCbCr10BiPlanarVideoRange,
    kCVPixelFormatType_420YpCbCr8BiPlanarFullRange,
    kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange, CVPixelBuffer, CVPixelBufferGetBaseAddress,
    CVPixelBufferGetBaseAddressOfPlane, CVPixelBufferGetBytesPerRow,
    CVPixelBufferGetBytesPerRowOfPlane, CVPixelBufferGetHeight, CVPixelBufferGetHeightOfPlane,
    CVPixelBufferGetPixelFormatType, CVPixelBufferGetWidth, CVPixelBufferGetWidthOfPlane,
    CVPixelBufferLockBaseAddress, CVPixelBufferLockFlags, CVPixelBufferUnlockBaseAddress,
};

use crate::bench::marker::LumaImage;
use crate::bench::{BenchTap, Crop};
use crate::media_shared::present::{FramePixels, FrameSurface};

/// Offer one decoded frame to the tap as it goes to the pacer. `now_ms` is the wall clock
/// (unix ms); the tap reads it after the crop is copied, and copies and decodes with no lock held
/// ([`BenchTap::offer`]).
pub(crate) fn offer(tap: &BenchTap, surface: &FrameSurface, now_ms: impl Fn() -> f64) {
    let (width, height) = surface.dims();
    tap.offer(width as usize, height as usize, now_ms, |crop| {
        luma_crop(surface, crop)
    });
}

/// The top-left `crop` of `surface`'s luma, or `None` when it cannot be read.
pub(crate) fn luma_crop(surface: &FrameSurface, crop: Crop) -> Option<LumaImage> {
    match surface {
        FrameSurface::Pixels(
            FramePixels::I420 {
                width, height, y, ..
            }
            | FramePixels::Nv12 {
                width, height, y, ..
            },
        ) => {
            let (width, height) = (*width as usize, *height as usize);
            let (w, h) = (crop.width.min(width), crop.height.min(height));
            if y.len() < width * height || w == 0 || h == 0 {
                return None;
            }
            let mut data = Vec::with_capacity(w * h);
            for row in 0..h {
                data.extend_from_slice(&y[row * width..row * width + w]);
            }
            LumaImage::new(w, h, data)
        }
        FrameSurface::CvPixelBuffer(frame) => luma_crop_from_pixel_buffer(frame.buffer(), crop),
    }
}

/// How plane 0 (or the packed buffer) holds luma.
#[derive(Clone, Copy)]
enum Layout {
    /// One byte of Y per pixel (NV12).
    Y8,
    /// Two bytes of Y per pixel, little-endian, the value in the high bits (P010).
    Y16,
    /// Four bytes per pixel, B G R A.
    Bgra,
}

/// The top-left `crop` of a pixel buffer's luma, read under a read-only lock.
pub(crate) fn luma_crop_from_pixel_buffer(buffer: &CVPixelBuffer, crop: Crop) -> Option<LumaImage> {
    #[allow(non_upper_case_globals)]
    let layout = match CVPixelBufferGetPixelFormatType(buffer) {
        kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange
        | kCVPixelFormatType_420YpCbCr8BiPlanarFullRange => Layout::Y8,
        kCVPixelFormatType_420YpCbCr10BiPlanarVideoRange
        | kCVPixelFormatType_420YpCbCr10BiPlanarFullRange => Layout::Y16,
        kCVPixelFormatType_32BGRA => Layout::Bgra,
        _ => return None,
    };
    // SAFETY: `buffer` is a live pixel buffer the caller retains; the lock is released below on
    // every path before returning.
    if unsafe { CVPixelBufferLockBaseAddress(buffer, CVPixelBufferLockFlags::ReadOnly) } != 0 {
        return None;
    }
    let (base, stride, width, height) = match layout {
        Layout::Y8 | Layout::Y16 => (
            CVPixelBufferGetBaseAddressOfPlane(buffer, 0),
            CVPixelBufferGetBytesPerRowOfPlane(buffer, 0),
            CVPixelBufferGetWidthOfPlane(buffer, 0),
            CVPixelBufferGetHeightOfPlane(buffer, 0),
        ),
        Layout::Bgra => (
            CVPixelBufferGetBaseAddress(buffer),
            CVPixelBufferGetBytesPerRow(buffer),
            CVPixelBufferGetWidth(buffer),
            CVPixelBufferGetHeight(buffer),
        ),
    };
    let (w, h) = (crop.width.min(width), crop.height.min(height));
    let bytes_per_pixel = match layout {
        Layout::Y8 => 1,
        Layout::Y16 => 2,
        Layout::Bgra => 4,
    };
    let image = if base.is_null() || w == 0 || h == 0 || stride < width * bytes_per_pixel {
        None
    } else {
        let mut data = Vec::with_capacity(w * h);
        for row in 0..h {
            // SAFETY: the base address is locked; `row < height` and `w <= width`, and a row
            // holds at least `width * bytes_per_pixel` bytes (checked above), so the slice stays
            // inside the plane.
            let line = unsafe {
                std::slice::from_raw_parts(base.cast::<u8>().add(row * stride), w * bytes_per_pixel)
            };
            match layout {
                Layout::Y8 => data.extend_from_slice(line),
                Layout::Y16 => data.extend(line.as_chunks::<2>().0.iter().map(|pair| pair[1])),
                Layout::Bgra => data.extend(line.as_chunks::<4>().0.iter().map(|p| {
                    ((77 * u32::from(p[2]) + 150 * u32::from(p[1]) + 29 * u32::from(p[0]) + 128)
                        >> 8) as u8
                })),
            }
        }
        LumaImage::new(w, h, data)
    };
    // SAFETY: paired with the lock above.
    unsafe { CVPixelBufferUnlockBaseAddress(buffer, CVPixelBufferLockFlags::ReadOnly) };
    image
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bench::marker::{synthetic_frame, MarkerFields, FLAG_INPUT_ECHO};
    use objc2_core_foundation::CFRetained;
    use objc2_core_video::CVPixelBufferCreate;
    use std::ptr::NonNull;

    fn fields() -> MarkerFields {
        MarkerFields {
            frame_index: 42,
            host_time_ms: 1_735_689_600_000,
            event_flags: FLAG_INPUT_ECHO,
            render_w: 1920,
            render_h: 1080,
            ..MarkerFields::default()
        }
    }

    /// An NV12 pixel buffer whose Y plane holds `luma` (padded rows, as Core Video lays them out).
    fn nv12(luma: &LumaImage) -> CFRetained<CVPixelBuffer> {
        let mut out: *mut CVPixelBuffer = std::ptr::null_mut();
        // SAFETY: a plain allocation with no attributes; `out` receives a +1 buffer.
        let status = unsafe {
            CVPixelBufferCreate(
                None,
                luma.width,
                luma.height,
                kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange,
                None,
                NonNull::from(&mut out),
            )
        };
        assert_eq!(status, 0);
        // SAFETY: created above with a +1 retain count.
        let buffer = unsafe { CFRetained::from_raw(NonNull::new(out).unwrap()) };
        // SAFETY: locked for writing, written inside plane 0's rows, unlocked.
        unsafe {
            assert_eq!(
                CVPixelBufferLockBaseAddress(&buffer, CVPixelBufferLockFlags::empty()),
                0
            );
            let base = CVPixelBufferGetBaseAddressOfPlane(&buffer, 0).cast::<u8>();
            let stride = CVPixelBufferGetBytesPerRowOfPlane(&buffer, 0);
            assert!(stride >= luma.width);
            for row in 0..luma.height {
                std::ptr::copy_nonoverlapping(
                    luma.data[row * luma.width..].as_ptr(),
                    base.add(row * stride),
                    luma.width,
                );
            }
            CVPixelBufferUnlockBaseAddress(&buffer, CVPixelBufferLockFlags::empty());
        }
        buffer
    }

    #[test]
    fn a_video_toolbox_shaped_frame_is_read_and_measured() {
        let luma = synthetic_frame(&fields(), 1280, 720, 0, 0, 6);
        let buffer = nv12(&luma);
        let crop = luma_crop_from_pixel_buffer(
            &buffer,
            Crop {
                width: 576,
                height: 512,
            },
        )
        .expect("the Y plane reads back");
        assert_eq!((crop.width, crop.height), (576, 512));
        let tap = BenchTap::new();
        let present = 1_735_689_600_045.0;
        let surface = FrameSurface::CvPixelBuffer(
            crate::media_shared::present::CvPixelBufferFrame::from_retained(buffer),
        );
        offer(&tap, &surface, || present);
        let report = tap.report();
        assert_eq!(report.decoded, 1, "{report:?}");
        assert!((report.g2g.unwrap().p50_ms - 45.0).abs() < 0.5);
    }

    #[test]
    fn the_software_path_reads_its_y_plane() {
        let luma = synthetic_frame(&fields(), 640, 360, 0, 0, 4);
        let surface = FrameSurface::Pixels(FramePixels::Nv12 {
            width: 640,
            height: 360,
            y: luma.data.clone(),
            uv: vec![128; 640 * 180],
        });
        let tap = BenchTap::new();
        offer(&tap, &surface, || 1_735_689_600_030.0);
        assert_eq!(tap.report().decoded, 1);
    }
}
