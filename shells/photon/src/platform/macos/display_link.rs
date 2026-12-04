//! A `CADisplayLink` from `NSView.displayLink(target:selector:)` (macOS 14+), calling a Rust
//! closure on the main run loop once per refresh of whichever display the view is on.
//!
//! The Rust twin of `shells/macos/.../DisplayLinkPacer.swift`: the same API, the same
//! `.common` run-loop mode (so it keeps ticking during a live resize), and the same choice to pin
//! `preferredFrameRateRange` to one rate.

use objc2::rc::Retained;
use objc2::runtime::NSObject;
use objc2::{define_class, msg_send, sel, AllocAnyThread, DefinedClass};
use objc2_app_kit::NSView;
use objc2_foundation::{NSRunLoop, NSRunLoopCommonModes};
use objc2_quartz_core::{CADisplayLink, CAFrameRateRange};

/// What one tick receives: the link's `targetTimestamp` (host-time seconds).
pub type TickFn = Box<dyn Fn(f64)>;

define_class!(
    // SAFETY: NSObject has no subclassing requirements; no `Drop` impl.
    #[unsafe(super(NSObject))]
    #[name = "PhotonDisplayLinkTarget"]
    #[ivars = TickFn]
    struct TickTarget;

    impl TickTarget {
        #[unsafe(method(step:))]
        fn step(&self, link: &CADisplayLink) {
            (self.ivars())(link.targetTimestamp());
        }
    }
);

impl TickTarget {
    fn new(tick: TickFn) -> Retained<Self> {
        let this = Self::alloc().set_ivars(tick);
        // SAFETY: `init` on a freshly allocated NSObject subclass.
        unsafe { msg_send![super(this), init] }
    }
}

/// A running display link. Invalidated on drop.
pub struct DisplayLink {
    link: Retained<CADisplayLink>,
    // The link retains its target; held too so the closure's lifetime is obvious here.
    _target: Retained<TickTarget>,
}

impl DisplayLink {
    /// Start ticking `tick` at `fps` against the display `view` is on.
    pub fn start(view: &NSView, fps: f32, tick: TickFn) -> Self {
        let target = TickTarget::new(tick);
        // SAFETY: `target` implements `step:` with the `(CADisplayLink*)` signature AppKit calls.
        let link = unsafe { view.displayLinkWithTarget_selector(&target, sel!(step:)) };
        link.setPreferredFrameRateRange(CAFrameRateRange {
            minimum: fps,
            maximum: fps,
            preferred: fps,
        });
        // SAFETY: main run loop, a CoreFoundation-provided mode constant.
        unsafe { link.addToRunLoop_forMode(&NSRunLoop::mainRunLoop(), NSRunLoopCommonModes) };
        DisplayLink {
            link,
            _target: target,
        }
    }

    /// Stop ticking (`paused`), or tick again from the next refresh.
    pub fn set_paused(&self, paused: bool) {
        if self.link.isPaused() != paused {
            self.link.setPaused(paused);
        }
    }
}

impl Drop for DisplayLink {
    fn drop(&mut self) {
        self.link.invalidate();
    }
}
