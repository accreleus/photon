//! The blur behind glass that lies over the stream (`crate::glass`, the HUD): one
//! `NSVisualEffectView` per surface, between the video view and GPUI's.
//!
//! GPUI's drawable is clear over the picture (the video is a sibling view below it,
//! `video_host`), so GPUI's own blur has nothing to read there. An `NSVisualEffectView` with
//! within-window blending blurs what the window draws below it, the video layer included, and
//! GPUI draws the surface's tint and edge over it (`Style::backed`). The views are kept in a pool,
//! inserted directly below GPUI's view (so above the video's), and hidden when unused. The
//! material is the system's dark HUD material; its blur radius and saturation are the system's,
//! not the tokens' (README, "Glass").
//!
//! **In step with GPUI's frame.** GPUI presents its drawable from the GPU, after the frame's
//! command buffer is scheduled, not in the main thread's Core Animation transaction; moving the
//! views during the paint would show them a frame before the GPUI content they sit under. So a
//! paint only *stages* where the views go ([`stage`]); when that changed, the app paints
//! [`present_hook`] in the same frame, whose draw adds a scheduled handler to the frame's
//! command buffer, and that handler applies the staged frames on the main queue
//! ([`apply_staged`]), in one transaction with implicit animations off. A frame whose command
//! buffer never ran (no drawable) leaves the change staged; the next paint applies it directly.
//!
//! The picture's own move into the room the HUD leaves (`video_host::fit_picture`) is staged the
//! same way, tagged with a serial the hook captures when its frame is encoded, and applied by the
//! same handler, so the picture, the backdrops and GPUI's frame land together.
//!
//! **Corners.** One radius per layer (Core Animation's `cornerRadius`), on the corners that have
//! one (`maskedCorners`): a surface whose rounded corners differ in radius gets the largest on
//! all of them. Every glass surface here rounds its corners alike (the HUD's inward corners).

use quasar_client_core::timing::{Duration, Instant};
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Mutex;

use dispatch2::{DispatchQueue, MainThreadBound};
use gpui::{Bounds, CustomDraw, CustomDrawId, Pixels};
use gpui_macos::{MetalCustomDraw, MetalCustomDrawAdapter};
use objc2::rc::Retained;
use objc2::{MainThreadMarker, MainThreadOnly as _};
use objc2_app_kit::{
    NSAppearance, NSAppearanceCustomization as _, NSAppearanceNameDarkAqua, NSView,
    NSVisualEffectBlendingMode, NSVisualEffectMaterial, NSVisualEffectState, NSVisualEffectView,
    NSWindowOrderingMode,
};
use objc2_core_foundation::CGRect;
use objc2_quartz_core::{CACornerMask, CATransaction};

use crate::glass::Backdrop;

/// Where one backdrop view goes: its frame in the container, its corner radii, its alpha.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Shown {
    pub frame: CGRect,
    pub radii: [f32; 4],
    pub alpha: f64,
}

// What the last paint staged, waiting for its frame's command buffer (plain data, so it crosses
// from Metal's handler thread to the main queue).
static STAGED: Mutex<Option<Vec<Shown>>> = Mutex::new(None);

thread_local! {
    static HOST: RefCell<Option<BackdropHost>> = const { RefCell::new(None) };
    static HOOK: CustomDrawId = gpui::register_custom_draw(Rc::new(MetalCustomDrawAdapter(
        Rc::new(PresentHook) as Rc<dyn MetalCustomDraw>,
    )));
}

/// A staged change older than this was not applied by its frame's command buffer (no drawable):
/// the next paint applies it.
const STAGED_STALE: Duration = Duration::from_millis(100);

/// Install the pool beside `gpui_view` (main thread, once per window).
pub fn install(gpui_view: Retained<NSView>) {
    HOST.with(|host| {
        *host.borrow_mut() = Some(BackdropHost {
            gpui_view,
            views: Vec::new(),
            shown: Vec::new(),
            wanted: Vec::new(),
            staged_at: None,
        });
    });
}

/// After a frame painted: where the backdrops must go for its glass `surfaces` over the shown
/// video's `region`. Answers whether the frame must paint [`present_hook`] (the backdrops change
/// with it).
pub fn stage(surfaces: &[Backdrop], region: Option<Bounds<Pixels>>) -> bool {
    // The picture's room (`video_host::fit_picture`) rides the same present.
    let picture = super::video_host::picture_staged();
    let backdrops = stage_backdrops(surfaces, region);
    picture || backdrops
}

fn stage_backdrops(surfaces: &[Backdrop], region: Option<Bounds<Pixels>>) -> bool {
    HOST.with(|host| {
        let mut host = host.borrow_mut();
        let Some(host) = host.as_mut() else {
            return false;
        };
        let wanted = host.wanted(surfaces, region);
        if wanted == host.wanted {
            // Unchanged since the last stage; a stage its frame never applied goes in now.
            if host
                .staged_at
                .is_some_and(|at| at.elapsed() >= STAGED_STALE)
            {
                if let Some(staged) = take_staged() {
                    host.apply(&staged);
                }
                host.staged_at = None;
            }
            return false;
        }
        host.wanted = wanted.clone();
        host.staged_at = Some(Instant::now());
        if let Ok(mut staged) = STAGED.lock() {
            *staged = Some(wanted);
        }
        true
    })
}

/// The draw that applies the staged backdrops when its frame's command buffer is scheduled.
pub fn present_hook() -> CustomDrawId {
    HOOK.with(|id| *id)
}

/// Apply the staged backdrops (main thread).
pub fn apply_staged() {
    let Some(staged) = take_staged() else {
        return;
    };
    HOST.with(|host| {
        if let Some(host) = host.borrow_mut().as_mut() {
            host.apply(&staged);
            host.staged_at = None;
        }
    });
}

fn take_staged() -> Option<Vec<Shown>> {
    STAGED.lock().ok().and_then(|mut staged| staged.take())
}

struct PresentHook;

impl CustomDraw for PresentHook {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

impl MetalCustomDraw for PresentHook {
    fn draw_metal(
        &self,
        _: &metal::DeviceRef,
        command_buffer: &metal::CommandBufferRef,
        _: &metal::TextureRef,
        _: Bounds<Pixels>,
        _: f32,
    ) {
        // The picture staged for this frame (`video_host`): its serial now, applied with the
        // backdrops when this command buffer is scheduled.
        let picture = super::video_host::pending_serial();
        let block = block2::RcBlock::new(move |_: std::ptr::NonNull<objc2::runtime::AnyObject>| {
            DispatchQueue::main().exec_async(move || {
                if let Some(serial) = picture {
                    super::video_host::apply_staged_picture(serial);
                }
                apply_staged();
            });
        });
        // SAFETY: both pointee types are views of the same Objective-C block pointer ABI (as
        // GPUI's own renderer passes its completion block).
        unsafe {
            command_buffer.add_scheduled_handler(&*block2::RcBlock::as_ptr(&block).cast());
        }
    }
}

/// The pool of backdrop views beside one GPUI view.
struct BackdropHost {
    gpui_view: Retained<NSView>,
    /// Main-thread views; `MainThreadBound` so a drop off the main thread removes them there.
    views: Vec<MainThreadBound<Retained<NSVisualEffectView>>>,
    /// What each view shows now (`None`: hidden), so an unchanged frame touches nothing.
    shown: Vec<Option<Shown>>,
    /// What the last paint staged.
    wanted: Vec<Shown>,
    staged_at: Option<Instant>,
}

impl BackdropHost {
    /// A backdrop for each glass surface of the frame over the video's `region`.
    fn wanted(&self, surfaces: &[Backdrop], region: Option<Bounds<Pixels>>) -> Vec<Shown> {
        let Some(region) = region else {
            return Vec::new();
        };
        surfaces
            .iter()
            .filter(|surface| surface.over_video && surface.bounds.intersects(&region))
            .map(|surface| Shown {
                frame: super::video_host::ns_frame(&self.gpui_view, surface.bounds),
                radii: surface.radii,
                alpha: f64::from(surface.opacity),
            })
            .collect()
    }

    fn apply(&mut self, wanted: &[Shown]) {
        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };
        CATransaction::begin();
        CATransaction::setDisableActions(true);
        for (index, next) in wanted.iter().enumerate() {
            if index == self.views.len() {
                let view = self.make_view(mtm);
                self.views.push(MainThreadBound::new(view, mtm));
                self.shown.push(None);
            }
            if self.shown[index] == Some(*next) {
                continue;
            }
            let view = self.views[index].get(mtm);
            view.setFrame(next.frame);
            view.setAlphaValue(next.alpha);
            if let Some(layer) = view.layer() {
                let (radius, corners) = corner_mask(next.radii);
                // A pill's radius is "as round as it gets": at most half the short side.
                let half = next.frame.size.width.min(next.frame.size.height) / 2.0;
                layer.setCornerRadius(radius.min(half));
                layer.setMaskedCorners(corners);
                layer.setMasksToBounds(true);
            }
            view.setHidden(false);
            self.shown[index] = Some(*next);
        }
        for index in wanted.len()..self.views.len() {
            if self.shown[index].take().is_some() {
                self.views[index].get(mtm).setHidden(true);
            }
        }
        CATransaction::commit();
    }

    fn make_view(&self, mtm: MainThreadMarker) -> Retained<NSVisualEffectView> {
        let view = NSVisualEffectView::initWithFrame(NSVisualEffectView::alloc(mtm), CGRect::ZERO);
        // The material's own tint is slight beside `glass-hud-tint` (.74) drawn over it; HUD,
        // full-screen UI and under-window materials measured alike in the real window.
        view.setMaterial(NSVisualEffectMaterial::HUDWindow);
        view.setBlendingMode(NSVisualEffectBlendingMode::WithinWindow);
        view.setState(NSVisualEffectState::Active);
        // SAFETY: an AppKit-provided constant string.
        let dark = NSAppearance::appearanceNamed(unsafe { NSAppearanceNameDarkAqua });
        view.setAppearance(dark.as_deref());
        view.setWantsLayer(true);
        view.setHidden(true);
        // SAFETY: plain AppKit getter on the main thread.
        if let Some(container) = unsafe { self.gpui_view.superview() } {
            container.addSubview_positioned_relativeTo(
                &view,
                NSWindowOrderingMode::Below,
                Some(&self.gpui_view),
            );
        }
        view
    }
}

/// One corner radius for the layer (the largest) and the corners that carry it. The views are
/// not flipped: `MinY` is the bottom.
fn corner_mask(radii: [f32; 4]) -> (f64, CACornerMask) {
    let [top_left, top_right, bottom_right, bottom_left] = radii;
    let mut mask = CACornerMask::empty();
    for (radius, corner) in [
        (top_left, CACornerMask::LayerMinXMaxYCorner),
        (top_right, CACornerMask::LayerMaxXMaxYCorner),
        (bottom_right, CACornerMask::LayerMaxXMinYCorner),
        (bottom_left, CACornerMask::LayerMinXMinYCorner),
    ] {
        if radius > 0.0 {
            mask |= corner;
        }
    }
    let radius = top_left.max(top_right).max(bottom_right).max(bottom_left);
    (f64::from(radius), mask)
}

impl Drop for BackdropHost {
    fn drop(&mut self) {
        // AppKit only on the main thread: there directly, else sent there.
        for view in self.views.drain(..) {
            dispatch2::run_on_main(move |mtm| view.get(mtm).removeFromSuperview());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A HUD docked to the bottom rounds only its top corners.
    #[test]
    fn rounded_corners_map_to_the_unflipped_layer() {
        let (radius, mask) = corner_mask([12.0, 12.0, 0.0, 0.0]);
        assert_eq!(radius, 12.0);
        assert_eq!(
            mask,
            CACornerMask::LayerMinXMaxYCorner | CACornerMask::LayerMaxXMaxYCorner
        );
        assert_eq!(corner_mask([0.0; 4]).1, CACornerMask::empty());
    }
}
