//! The video region: a `CAMetalLayer`, hosted in its own `NSView`, **below** GPUI's view.
//!
//! This is approach B of the GPUI spike (see `shells/photon/README.md`). GPUI on macOS draws into a `CAMetalLayer` owned by its
//! `GPUIView`, which it adds as a subview of the window's `contentView`
//! (`gpui_macos/src/window.rs`, `content_view.addSubview_(native_view)`). A sublayer of that
//! layer would composite *over* GPUI's content, so the video gets a sibling view instead,
//! inserted below GPUI's with `addSubview:positioned:NSWindowBelow relativeTo:` — the same call
//! the fork itself uses to put its blur view under the UI for `WindowBackgroundAppearance::Blurred`.
//! The window is opened `Transparent`, so GPUI clears to alpha 0 and the video shows wherever the
//! UI paints nothing.
//!
//! The layer is configured exactly as `shells/macos`'s `MetalNSView.makeBackingLayer` does,
//! because `core`'s present path (`media_shared::metal_render`) is untouched and expects that
//! shell contract: the shell owns `frame`/`contentsScale`, the core binds `device`/`pixelFormat`
//! and sizes `drawableSize` from `bounds × contentsScale`.
//!
//! **One layer per player.** A player that is being replaced keeps running its teardown on its
//! own thread after the new one exists, and its media engine holds the address of the layer it
//! was given. So the view never hands a second player a layer an earlier one was given:
//! [`VideoHost::replace_layer`] swaps in a fresh layer and returns the old one, which the caller
//! keeps alive (the engine holds it unretained) until that player's worker has finished. The old
//! engine can go on presenting into it, off screen, but never into the new player's layer.
//!
//! **The picture makes room for the HUD** (`model::room`). The view keeps the video region's size
//! (no surface rebind, the drawable and the stream untouched); the layer sits in a *stage* layer
//! that is scaled and moved into the fitted box, the rest of the view showing the letterbox
//! (`video-letterbox`, black, as the layer's own bars). The view hosts a root layer, the stage is
//! its sublayer and the `CAMetalLayer` the stage's. The stage's transform is staged by the frame's
//! layout ([`VideoHost::fit_picture`]) and applied with the glass backdrops when that frame's
//! command buffer is scheduled (`backdrop_host`), so the picture and the HUD GPUI draws move in
//! the same frame.

use std::cell::RefCell;
use std::sync::Mutex;

use gpui::{Bounds, Pixels, Window};
use objc2::rc::Retained;
use objc2::{MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{NSView, NSWindow, NSWindowOrderingMode};
use objc2_core_foundation::{CGAffineTransform, CGPoint, CGRect, CGSize};
use objc2_core_graphics::CGColor;
use objc2_quartz_core::{kCAGravityResizeAspect, CALayer, CAMetalLayer, CATransaction};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

/// Backing-pixel size of the region, the unit `core`'s `attach_metal_layer` and
/// `reconfigure_surface` take.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SurfacePx {
    pub width: u32,
    pub height: u32,
}

/// The video `NSView` + `CAMetalLayer`, owned by the shell for the life of the window.
pub struct VideoHost {
    view: Retained<NSView>,
    /// The layer the picture is scaled and moved in (the room the HUD leaves); the current
    /// `layer` is its one sublayer.
    stage: Retained<CALayer>,
    layer: Retained<CAMetalLayer>,
    gpui_view: Retained<NSView>,
    /// Last region applied, in GPUI window coordinates (points, top-left origin).
    placed: Option<(Bounds<Pixels>, f64)>,
    /// Where the view is, kept across [`Self::forget_placement`] (for the glass backdrops).
    region: Option<Bounds<Pixels>>,
    /// The backing size last reported to the caller (the engine's surface): reported again only
    /// once the view's frame for a new size has been applied at a present.
    reported: Option<SurfacePx>,
}

impl VideoHost {
    /// Create the video view and insert it below GPUI's view in `window`.
    ///
    /// Must run on the main thread with a live macOS GPUI window.
    pub fn attach(window: &Window) -> Result<Self, String> {
        let mtm = MainThreadMarker::new().ok_or("VideoHost::attach off the main thread")?;
        let handle = HasWindowHandle::window_handle(window)
            .map_err(|error| format!("no window handle: {error}"))?;
        let RawWindowHandle::AppKit(appkit) = handle.as_raw() else {
            return Err("GPUI window is not an AppKit window".into());
        };
        // SAFETY: gpui_macos hands out its live `GPUIView` (an NSView subclass) as the AppKit
        // handle (`impl HasWindowHandle for MacWindow`); retaining it keeps it valid for us.
        let gpui_view: Retained<NSView> =
            unsafe { Retained::retain(appkit.ns_view.as_ptr().cast::<NSView>()) }
                .ok_or("GPUI's NSView is null")?;
        // SAFETY: plain AppKit getter on the main thread.
        let container = unsafe { gpui_view.superview() }.ok_or("GPUI's view has no superview")?;
        Ok(Self::in_container(&container, gpui_view, mtm))
    }

    /// Create the video view in `container`, below `gpui_view` (which must be its subview).
    /// [`Self::attach`] with the window's views; public so the layer handling can be tested with
    /// plain `NSView`s.
    pub fn in_container(
        container: &NSView,
        gpui_view: Retained<NSView>,
        mtm: MainThreadMarker,
    ) -> Self {
        let scale = gpui_view
            .window()
            .map(|w: Retained<NSWindow>| w.backingScaleFactor())
            .unwrap_or(2.0);
        let layer = make_layer(scale);

        let view = NSView::initWithFrame(NSView::alloc(mtm), CGRect::ZERO);
        // Layer-hosting: our layers, not an AppKit-made backing layer. The root fills the view
        // with the letterbox; the stage holds the picture's layer and is what moves.
        let root = CALayer::new();
        let black = CGColor::new_generic_rgb(0.0, 0.0, 0.0, 1.0);
        root.setBackgroundColor(Some(&black));
        root.setMasksToBounds(true);
        let stage = CALayer::new();
        stage.addSublayer(&layer);
        root.addSublayer(&stage);
        view.setLayer(Some(&root));
        view.setWantsLayer(true);
        STAGE.with(|slot| {
            *slot.borrow_mut() = Some(Stage {
                view: view.clone(),
                layer: stage.clone(),
                applied: None,
                wanted: None,
            });
        });
        container.addSubview_positioned_relativeTo(
            &view,
            NSWindowOrderingMode::Below,
            Some(&gpui_view),
        );

        VideoHost {
            view,
            stage,
            layer,
            gpui_view,
            placed: None,
            region: None,
            reported: None,
        }
    }

    /// Put a fresh layer in the view and return the one it replaces. Call when the player the
    /// current layer was given is replaced or closed; keep the returned layer alive until that
    /// player's worker has finished, because its engine holds the layer's address unretained.
    ///
    /// The next [`Self::place`] reports a size again, so the next player is attached to the new
    /// layer even when the region has not moved.
    pub fn replace_layer(&mut self) -> Retained<CAMetalLayer> {
        let fresh = make_layer(self.layer.contentsScale());
        CATransaction::begin();
        CATransaction::setDisableActions(true);
        fresh.setFrame(self.stage.bounds());
        // SAFETY: `layer` is the stage's sublayer (the stage holds only it).
        unsafe { self.stage.replaceSublayer_with(&self.layer, &fresh) };
        CATransaction::commit();
        self.placed = None;
        self.reported = None;
        std::mem::replace(&mut self.layer, fresh)
    }

    /// The address of the layer the view hosts right now (for tests: it must be
    /// [`Self::layer_ptr`]).
    pub fn hosted_layer_ptr(&self) -> Option<u64> {
        // SAFETY: plain CoreAnimation getters on the main thread.
        let sublayers = unsafe { self.stage.sublayers() }?;
        sublayers
            .firstObject()
            .map(|layer| Retained::as_ptr(&layer) as usize as u64)
    }

    /// The layer's address, as `core`'s `NativeSurface::handle` (`NativeSurfaceKind::MetalLayer`)
    /// expects it: the unretained `CAMetalLayer*`. The host keeps it alive.
    pub fn layer_ptr(&self) -> u64 {
        Retained::as_ptr(&self.layer) as usize as u64
    }

    /// Show or hide the video view. Hidden outside a session: GPUI paints opaque over it
    /// anyway, but a hidden layer costs the compositor nothing.
    pub fn set_visible(&self, visible: bool) {
        if self.view.isHidden() == visible {
            self.view.setHidden(!visible);
        }
    }

    /// The window's number, the id `screencapture -l` takes.
    pub fn window_number(&self) -> Option<isize> {
        self.gpui_view.window().map(|window| window.windowNumber())
    }

    /// Move the video view to `bounds` (GPUI window coordinates). Returns the backing size when
    /// it changed, so the caller can tell the engine (`reconfigure_surface`).
    ///
    /// Only the very first placement moves the view here. After that the view's frame, the
    /// stage's bounds, position and transform and the picture layer's frame are staged together
    /// by the frame's layout ([`Self::fit_picture`]) and applied at that frame's present, and the
    /// new backing size is answered only once that frame has applied it (a later layout; the
    /// present asks for one, [`on_resized`]): the view, the stage and the drawable's new size
    /// follow one another in that order, never the drawable first. The engine's drawable changes
    /// on its own thread at its next present; until then the old drawable is drawn aspect-fit in
    /// the new bounds (`kCAGravityResizeAspect`), never stretched or offset.
    pub fn place(&mut self, bounds: Bounds<Pixels>, scale: f64) -> Option<SurfacePx> {
        if self.placed != Some((bounds, scale)) {
            self.placed = Some((bounds, scale));
            self.region = Some(bounds);
            let frame = ns_frame(&self.gpui_view, bounds);
            // No implicit animation: the layer must land where GPUI drew this frame.
            CATransaction::begin();
            CATransaction::setDisableActions(true);
            let placed_before = STAGE.with(|slot| {
                slot.borrow()
                    .as_ref()
                    .is_some_and(|stage| stage.applied.is_some())
            });
            if !placed_before {
                let whole = Picture::whole(frame);
                whole.apply(&self.stage, &self.view);
                STAGE.with(|slot| {
                    if let Some(stage) = slot.borrow_mut().as_mut() {
                        stage.applied = Some(whole);
                    }
                });
            }
            if self.layer.contentsScale() != scale {
                self.layer.setContentsScale(scale);
            }
            CATransaction::commit();
        }
        // The size the view has now (applied at a present), once per change.
        let size = self.backing_px();
        if self.reported == Some(size) {
            return None;
        }
        self.reported = Some(size);
        Some(size)
    }

    /// Scale the picture into `fitted` (window points) inside the view at `region`: staged with a
    /// serial, and applied at the present of the frame that staged it (`backdrop_host`'s hook).
    /// Answers whether something new was staged.
    pub fn fit_picture(&self, region: Bounds<Pixels>, fitted: Bounds<Pixels>) -> bool {
        let frame = ns_frame(&self.gpui_view, region);
        stage_picture(Picture::fitted(region, fitted, frame))
    }

    /// Where the picture's stage is now, as Core Animation holds it (its bounds, position and
    /// transform read back from the layer), in window points: the box the picture is scaled into.
    /// For the automation driver, to check the layer against the model's `fitted` box.
    pub fn applied_box(&self) -> Option<Bounds<Pixels>> {
        let region = self.region?;
        let bounds = self.stage.bounds();
        let position = self.stage.position();
        let transform = self.stage.affineTransform();
        let (w, h) = (
            bounds.size.width * transform.a,
            bounds.size.height * transform.d,
        );
        let view_h = f64::from(f32::from(region.size.height));
        let x = f64::from(f32::from(region.origin.x)) + position.x - w / 2.0;
        // The view's layers are not flipped: the position's y runs up from the bottom.
        let y = f64::from(f32::from(region.origin.y)) + (view_h - position.y) - h / 2.0;
        Some(Bounds {
            origin: gpui::point(gpui::px(x as f32), gpui::px(y as f32)),
            size: gpui::size(gpui::px(w as f32), gpui::px(h as f32)),
        })
    }

    /// Forget the last placement: the next [`VideoHost::place`] answers with the size again.
    pub fn forget_placement(&mut self) {
        self.placed = None;
        self.reported = None;
    }

    /// `bounds × contentsScale`, rounded the way `shells/macos` rounds it.
    pub fn backing_px(&self) -> SurfacePx {
        // The view's own size: the picture's layer takes it at the frame's present.
        let bounds = self.view.bounds();
        let scale = self.layer.contentsScale();
        SurfacePx {
            width: ((bounds.size.width * scale).round() as u32).max(1),
            height: ((bounds.size.height * scale).round() as u32).max(1),
        }
    }

    pub fn gpui_view(&self) -> &NSView {
        &self.gpui_view
    }

    /// Slide the offline stack's test card `step` points to the left (wrapping), as a playing
    /// picture changes every frame.
    #[cfg(feature = "fake-engine")]
    pub fn move_test_card(&self, step: f64) {
        let Some(card) = test_card::of(&self.layer) else {
            return;
        };
        let mut frame = card.frame();
        frame.origin.x = (frame.origin.x - step) % test_card::PERIOD;
        CATransaction::begin();
        CATransaction::setDisableActions(true);
        card.setFrame(frame);
        CATransaction::commit();
    }

    /// Where the video view is (GPUI window coordinates) while it is shown; `None` when hidden
    /// or never placed.
    pub fn shown_region(&self) -> Option<Bounds<Pixels>> {
        if self.view.isHidden() {
            None
        } else {
            self.region
        }
    }
}

/// Where the stage goes: its size (the view's), its centre in the view's (unflipped) layer
/// space, and its scale.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Picture {
    /// The video view's frame in its container (`ns_frame`).
    pub frame: CGRect,
    pub width: f64,
    pub height: f64,
    pub center_x: f64,
    pub center_y: f64,
    pub scale: f64,
}

impl Picture {
    /// The picture filling the view at `frame`.
    fn whole(frame: CGRect) -> Picture {
        let size = frame.size;
        Picture {
            frame,
            width: size.width,
            height: size.height,
            center_x: size.width / 2.0,
            center_y: size.height / 2.0,
            scale: 1.0,
        }
    }

    /// The stage of a view at `region`, scaled and moved into `fitted` (both window points,
    /// top-left origin; `fitted` is `region` scaled, `model::room::fitted_box`).
    pub fn fitted(region: Bounds<Pixels>, fitted: Bounds<Pixels>, frame: CGRect) -> Picture {
        let f = |p: Pixels| f64::from(f32::from(p));
        let (width, height) = (f(region.size.width), f(region.size.height));
        let scale = if width > 0.0 {
            f(fitted.size.width) / width
        } else {
            1.0
        };
        let from_top = f(fitted.origin.y) - f(region.origin.y) + f(fitted.size.height) / 2.0;
        Picture {
            frame,
            width,
            height,
            center_x: f(fitted.origin.x) - f(region.origin.x) + f(fitted.size.width) / 2.0,
            // The view's layers are not flipped: y runs up from the bottom.
            center_y: height - from_top,
            scale,
        }
    }

    fn apply(&self, stage: &CALayer, view: &NSView) {
        view.setFrame(self.frame);
        let bounds = CGRect {
            origin: CGPoint { x: 0.0, y: 0.0 },
            size: CGSize {
                width: self.width,
                height: self.height,
            },
        };
        stage.setBounds(bounds);
        // The picture's layer fills the stage (its one sublayer).
        // SAFETY: plain CoreAnimation getters on the main thread.
        if let Some(layer) = unsafe { stage.sublayers() }.and_then(|layers| layers.firstObject()) {
            layer.setFrame(bounds);
        }
        stage.setPosition(CGPoint {
            x: self.center_x,
            y: self.center_y,
        });
        stage.setAffineTransform(CGAffineTransform {
            a: self.scale,
            b: 0.0,
            c: 0.0,
            d: self.scale,
            tx: 0.0,
            ty: 0.0,
        });
    }
}

/// The video view, its stage layer and what was staged for it (main thread).
struct Stage {
    view: Retained<NSView>,
    layer: Retained<CALayer>,
    applied: Option<Picture>,
    wanted: Option<Picture>,
}

thread_local! {
    static STAGE: RefCell<Option<Stage>> = const { RefCell::new(None) };
    static RESIZED: RefCell<Option<Box<dyn Fn()>>> = const { RefCell::new(None) };
}

/// Run `hook` (main thread) when a present applied a new size to the video view: the app asks for
/// a layout then, whose [`VideoHost::place`] answers the new backing size to the engine.
pub fn on_resized(hook: Box<dyn Fn()>) {
    RESIZED.with(|slot| *slot.borrow_mut() = Some(hook));
}

// What the layouts staged, each with its serial, waiting for its frame's present (plain data, so
// it crosses from Metal's handler thread to the main queue). A frame's hook captures the newest
// serial when its command buffer is encoded and applies exactly that one when it is scheduled,
// dropping the older ones. A frame that never presents (no drawable) leaves its entry pending; the
// next frame's hook (the backdrops ask for one while anything is pending) applies it or a newer
// one at that frame's own present. Nothing is ever applied on a timer, so a staged picture never
// lands between two presents.
static STAGED: Mutex<Vec<(u64, Picture)>> = Mutex::new(Vec::new());
static SERIAL: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn stage_picture(picture: Picture) -> bool {
    STAGE.with(|slot| {
        let mut slot = slot.borrow_mut();
        let Some(stage) = slot.as_mut() else {
            return false;
        };
        if stage.wanted == Some(picture) {
            return false;
        }
        stage.wanted = Some(picture);
        let serial = SERIAL.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
        if let Ok(mut staged) = STAGED.lock() {
            staged.push((serial, picture));
        }
        true
    })
}

/// After a paint: whether a picture waits for a present (`backdrop_host` paints its hook then).
pub fn picture_staged() -> bool {
    STAGED.lock().is_ok_and(|staged| !staged.is_empty())
}

/// The newest staged picture's serial, captured by the frame's hook as its command buffer is
/// encoded (main thread).
pub fn pending_serial() -> Option<u64> {
    STAGED
        .lock()
        .ok()
        .and_then(|staged| staged.iter().map(|(serial, _)| *serial).max())
}

/// Apply the picture staged as `serial`, at its frame's present (main thread), and drop it and
/// every older one. A serial already dropped (a newer one went in first) applies nothing.
pub fn apply_staged_picture(serial: u64) {
    let picture = STAGED.lock().ok().and_then(|mut staged| {
        let found = staged
            .iter()
            .find(|(at, _)| *at == serial)
            .map(|(_, picture)| *picture);
        staged.retain(|(at, _)| *at > serial);
        found
    });
    let Some(picture) = picture else {
        return;
    };
    let resized = STAGE.with(|slot| {
        let mut slot = slot.borrow_mut();
        let Some(stage) = slot.as_mut() else {
            return false;
        };
        if stage.applied == Some(picture) {
            return false;
        }
        let resized = stage
            .applied
            .is_none_or(|applied| applied.frame.size != picture.frame.size);
        CATransaction::begin();
        CATransaction::setDisableActions(true);
        picture.apply(&stage.layer, &stage.view);
        CATransaction::commit();
        stage.applied = Some(picture);
        resized
    });
    // A new size: a layout answers it to the engine (outside the stage's borrow).
    if resized {
        RESIZED.with(|hook| {
            if let Some(hook) = hook.borrow().as_ref() {
                hook();
            }
        });
    }
}

/// GPUI bounds (points, origin top-left of `gpui_view`) → a frame in its superview's coordinate
/// space, honouring whether that container is flipped. For a sibling view of GPUI's.
pub fn ns_frame(gpui_view: &NSView, bounds: Bounds<Pixels>) -> CGRect {
    let gpui_frame = gpui_view.frame();
    let x = f64::from(f32::from(bounds.origin.x));
    let y = f64::from(f32::from(bounds.origin.y));
    let w = f64::from(f32::from(bounds.size.width));
    let h = f64::from(f32::from(bounds.size.height));
    // SAFETY: plain AppKit getter on the main thread.
    let flipped = unsafe { gpui_view.superview() }.is_some_and(|c| c.isFlipped());
    let origin_y = if flipped {
        gpui_frame.origin.y + y
    } else {
        gpui_frame.origin.y + gpui_frame.size.height - (y + h)
    };
    CGRect {
        origin: CGPoint {
            x: gpui_frame.origin.x + x,
            y: origin_y,
        },
        size: CGSize {
            width: w,
            height: h,
        },
    }
}

/// A video layer configured as `shells/macos`'s `MetalNSView.makeBackingLayer` configures it.
fn make_layer(scale: f64) -> Retained<CAMetalLayer> {
    let layer = CAMetalLayer::new();
    layer.setContentsScale(scale);
    layer.setFramebufferOnly(false);
    layer.setOpaque(true);
    // SAFETY: a CoreAnimation-provided constant string.
    layer.setContentsGravity(unsafe { kCAGravityResizeAspect });
    let black = CGColor::new_generic_rgb(0.0, 0.0, 0.0, 1.0);
    layer.setBackgroundColor(Some(&black));
    #[cfg(feature = "fake-engine")]
    test_card::add(&layer);
    layer
}

/// The offline stack's picture (`fake-engine` builds): the fake engine presents nothing, so the
/// video layer carries a test card of coloured squares instead, for glass over the picture to
/// blur (README, "Glass"). [`VideoHost::move_test_card`] slides it, as a playing stream moves.
#[cfg(feature = "fake-engine")]
mod test_card {
    use objc2::rc::Retained;
    use objc2_core_foundation::{CGPoint, CGRect, CGSize};
    use objc2_core_graphics::CGColor;
    use objc2_quartz_core::{CALayer, CAMetalLayer};

    /// Square side and grid, points: wider and taller than any display, by one period (two
    /// squares) across so a slide never shows an edge.
    const SIDE: f64 = 120.0;
    const COLUMNS: usize = 36;
    const ROWS: usize = 20;
    pub const PERIOD: f64 = SIDE * 2.0;

    pub fn add(layer: &CAMetalLayer) {
        let card = CALayer::new();
        card.setFrame(CGRect {
            origin: CGPoint { x: 0.0, y: 0.0 },
            size: CGSize {
                width: SIDE * COLUMNS as f64,
                height: SIDE * ROWS as f64,
            },
        });
        for row in 0..ROWS {
            for column in 0..COLUMNS {
                let square = CALayer::new();
                square.setFrame(CGRect {
                    origin: CGPoint {
                        x: column as f64 * SIDE,
                        y: row as f64 * SIDE,
                    },
                    size: CGSize {
                        width: SIDE,
                        height: SIDE,
                    },
                });
                let [r, g, b] = hue((column / 2 * 37 + row * 23) % 360);
                let light = if (row + column) % 2 == 0 { 1.0 } else { 0.35 };
                let colour = CGColor::new_generic_rgb(r * light, g * light, b * light, 1.0);
                square.setBackgroundColor(Some(&colour));
                card.addSublayer(&square);
            }
        }
        layer.setMasksToBounds(true);
        layer.addSublayer(&card);
    }

    /// The card, if the layer has one.
    pub fn of(layer: &CAMetalLayer) -> Option<Retained<CALayer>> {
        // SAFETY: plain CoreAnimation getters on the main thread.
        let sublayers = unsafe { layer.sublayers() }?;
        sublayers.firstObject()
    }

    fn hue(degrees: usize) -> [f64; 3] {
        let h = degrees as f64 / 60.0;
        let x = 1.0 - (h % 2.0 - 1.0).abs();
        match h as usize {
            0 => [1.0, x, 0.0],
            1 => [x, 1.0, 0.0],
            2 => [0.0, 1.0, x],
            3 => [0.0, x, 1.0],
            4 => [x, 0.0, 1.0],
            _ => [1.0, 0.0, x],
        }
    }
}

impl Drop for VideoHost {
    fn drop(&mut self) {
        STAGE.with(|slot| slot.borrow_mut().take());
        self.view.removeFromSuperview();
    }
}

#[cfg(test)]
mod tests {
    use super::Picture;
    use gpui::{point, px, size, Bounds};
    use objc2_core_foundation::CGRect;

    /// The y-flip: a box near the top of the region puts the stage's centre high in the view's
    /// (unflipped) layer space; one at the bottom, low. Retina does not enter: points throughout.
    #[test]
    fn the_stage_position_is_flipped_into_layer_space() {
        let region = Bounds {
            origin: point(px(0.0), px(28.0)),
            size: size(px(1000.0), px(600.0)),
        };
        // Scaled to half, flush with the region's top-left.
        let top = Bounds {
            origin: point(px(0.0), px(28.0)),
            size: size(px(500.0), px(300.0)),
        };
        let picture = Picture::fitted(region, top, CGRect::ZERO);
        assert_eq!(picture.scale, 0.5);
        assert_eq!((picture.width, picture.height), (1000.0, 600.0));
        assert_eq!(picture.center_x, 250.0);
        assert_eq!(
            picture.center_y, 450.0,
            "600 - 150: near the top of the layer"
        );
        // Flush with the bottom instead.
        let bottom = Bounds {
            origin: point(px(500.0), px(328.0)),
            size: size(px(500.0), px(300.0)),
        };
        let picture = Picture::fitted(region, bottom, CGRect::ZERO);
        assert_eq!((picture.center_x, picture.center_y), (750.0, 150.0));
        // The whole region: no move, no scale.
        let whole = Picture::fitted(region, region, CGRect::ZERO);
        assert_eq!(whole.scale, 1.0);
        assert_eq!((whole.center_x, whole.center_y), (500.0, 300.0));
    }
}
