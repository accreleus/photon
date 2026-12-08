//! The pilot's `scroll_trace` on macOS (feature `automation`): real scroll events, made as the
//! window server makes a trackpad's or a mouse wheel's (`CGEventCreateScrollWheelEvent2`, with the
//! continuous flag, the gesture and momentum phases and the point deltas a trackpad sets) on their
//! own clock by a thread of their own, and handed on the main thread to the view under the point
//! as an `NSEvent` ([`to_window`] says why not through the event queue). From there they take a
//! device's path: GPUI's view, its wheel listener, the page's offset, the frames. The probe
//! (`macos_input::scroll_probe`) records each event and the view the page's offset at every
//! frame. Nothing here decides anything: `photon::automation::scroll_trace` plans the events and
//! judges the frames.

use quasar_client_core::timing::{Duration, Instant};
use std::cell::RefCell;
use std::ffi::c_void;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;

use objc2_app_kit::NSView;
use objc2_core_foundation::CGPoint;
use photon::automation::scroll_trace::{
    phase, PlannedEvent, ScrollDevice, ScrollSamples, ScrollTraceSpec, SeenFrame,
};

type CGEventRef = *mut c_void;

#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    fn CGEventCreateScrollWheelEvent2(
        source: *const c_void,
        units: u32,
        wheel_count: u32,
        wheel1: i32,
        wheel2: i32,
        wheel3: i32,
    ) -> CGEventRef;
    fn CGEventSetIntegerValueField(event: CGEventRef, field: u32, value: i64);
    fn CGEventSetDoubleValueField(event: CGEventRef, field: u32, value: f64);
    fn CGEventSetLocation(event: CGEventRef, location: CGPoint);
}

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    fn CFRelease(object: *const c_void);
}

/// `CGScrollEventUnit`.
const UNIT_PIXEL: u32 = 0;
const UNIT_LINE: u32 = 1;
/// `CGEventField`s.
const SCROLL_IS_CONTINUOUS: u32 = 88;
const SCROLL_FIXED_PT_DELTA_1: u32 = 93;
const SCROLL_POINT_DELTA_1: u32 = 96;
const SCROLL_PHASE: u32 = 99;
const SCROLL_MOMENTUM_PHASE: u32 = 123;

/// How long the page must have been still, after the last event was posted, for the trace to
/// end.
const SETTLE: Duration = Duration::from_millis(400);

/// A trace running.
pub struct ScrollTrace {
    pub spec: ScrollTraceSpec,
    samples: Rc<RefCell<ScrollSamples>>,
    /// The poster has sent its last event.
    posted: Arc<AtomicBool>,
    /// When the page's offset last changed (or the trace started).
    moved_at: Instant,
    last_offset: Option<f64>,
    window_number: isize,
    point: CGPoint,
    /// What the view says about the page being scrolled (its screen and scroll container).
    pub page: serde_json::Value,
}

impl ScrollTrace {
    /// Post `spec`'s events to `view`'s window (`window_number`) at `at` (points from the
    /// window's top-left: the middle of the page's scroll container), and record what comes in.
    pub fn start(
        spec: ScrollTraceSpec,
        view: &NSView,
        window_number: isize,
        at: (f64, f64),
        refresh_hz: f64,
    ) -> Result<Self, String> {
        let (point, expected) = window_point(view, at).ok_or("the window is not on a screen")?;
        MISPLACED.store(0, Ordering::Relaxed);
        let plan = spec.plan();
        let samples = Rc::new(RefCell::new(ScrollSamples {
            refresh_hz,
            planned: plan.iter().map(|event| event.dy).sum(),
            ..Default::default()
        }));
        let seen = Rc::clone(&samples);
        photon::platform::macos::macos_input::scroll_probe::set(Some(Box::new(move |event| {
            seen.borrow_mut().events.push(event);
        })));
        let posted = Arc::new(AtomicBool::new(false));
        let done = Arc::clone(&posted);
        let device = spec.device;
        std::thread::Builder::new()
            .name("photon-scroll-trace".into())
            .spawn(move || {
                post(&plan, device, point, expected, window_number);
                done.store(true, Ordering::Release);
            })
            .map_err(|error| format!("the poster thread did not start: {error}"))?;
        Ok(ScrollTrace {
            spec,
            samples,
            posted,
            moved_at: Instant::now(),
            last_offset: None,
            window_number,
            point,
            page: serde_json::Value::Null,
        })
    }

    /// A frame is rendering with the page at `offset` (points, positive down). Returns the
    /// frame's index, for [`Self::drawn`].
    /// `asked_next`: the view asked for the frame after this one (the page still gliding).
    pub fn frame(&mut self, offset: f64, asked_next: bool) -> usize {
        if self
            .last_offset
            .is_none_or(|last| (last - offset).abs() > 1e-3)
        {
            self.moved_at = Instant::now();
            self.last_offset = Some(offset);
        }
        let mut samples = self.samples.borrow_mut();
        samples.frames.push(SeenFrame {
            start: now(),
            done: None,
            offset,
            asked_next,
        });
        samples.frames.len() - 1
    }

    /// Where the frames are kept: the view's deferred end-of-draw stamp writes into it.
    pub fn samples(&self) -> Rc<RefCell<ScrollSamples>> {
        Rc::clone(&self.samples)
    }

    /// The report, once every event is posted and the page has been still for [`SETTLE`];
    /// `None` while it runs. The probe is removed when it ends.
    pub fn finished(&self) -> Option<serde_json::Map<String, serde_json::Value>> {
        if !self.posted.load(Ordering::Acquire) || self.moved_at.elapsed() < SETTLE {
            return None;
        }
        photon::platform::macos::macos_input::scroll_probe::set(None);
        let mut report = self.samples.borrow().report();
        report.insert(
            "device".into(),
            serde_json::json!(match self.spec.device {
                ScrollDevice::Trackpad => "trackpad",
                ScrollDevice::Wheel => "wheel",
            }),
        );
        report.insert("event_hz".into(), serde_json::json!(self.spec.event_hz));
        report.insert("momentum".into(), serde_json::json!(self.spec.momentum));
        report.insert("page".into(), self.page.clone());
        report.insert(
            "misplaced".into(),
            serde_json::json!(MISPLACED.load(Ordering::Relaxed)),
        );
        report.insert("posted".into(), serde_json::json!({"window": self.window_number, "global": [self.point.x, self.point.y]}));
        Some(report)
    }
}

/// Stamp frame `index`'s draw as over (from a callback deferred to the draw's end).
pub fn drawn(samples: &RefCell<ScrollSamples>, index: usize) {
    if let Some(frame) = samples.borrow_mut().frames.get_mut(index) {
        frame.done = Some(now());
    }
}

fn now() -> f64 {
    objc2_quartz_core::CACurrentMediaTime()
}

/// Where to put the events (`scroll_trace::quartz_point`), and where AppKit should read them back
/// in the window (from the bottom-left), for the check before each is delivered.
fn window_point(view: &NSView, at: (f64, f64)) -> Option<(CGPoint, (f64, f64))> {
    view.window()?;
    let mtm = objc2::MainThreadMarker::new()?;
    let primary_height = objc2_app_kit::NSScreen::screens(mtm)
        .firstObject()?
        .frame()
        .size
        .height;
    let content = view.frame().size.height;
    let (x, y) = photon::automation::scroll_trace::quartz_point(at, content, primary_height);
    Some((CGPoint { x, y }, (at.0, content - at.1)))
}

/// Events not delivered because AppKit did not read them back where they were meant to go.
static MISPLACED: AtomicUsize = AtomicUsize::new(0);

/// `CGEvent`'s opaque struct, for the message's type encoding.
#[repr(C)]
struct CGEventStruct {
    _private: [u8; 0],
}

// SAFETY: a pointer to CoreGraphics' `struct __CGEvent`, as AppKit's methods declare it.
unsafe impl objc2::RefEncode for CGEventStruct {
    const ENCODING_REF: objc2::Encoding =
        objc2::Encoding::Pointer(&objc2::Encoding::Struct("__CGEvent", &[]));
}

#[repr(C)]
struct DispatchQueue {
    _private: [u8; 0],
}

extern "C" {
    /// `dispatch_get_main_queue()` is this symbol's address.
    static _dispatch_main_q: DispatchQueue;
    fn dispatch_async_f(
        queue: *const DispatchQueue,
        context: *mut c_void,
        work: extern "C" fn(*mut c_void),
    );
}

/// One event on its way to the main thread: the `CGEvent` (owned) and the window to send it to.
struct Handoff {
    cg: usize,
    window_number: isize,
    /// Where AppKit must read it in the window (from the bottom-left).
    expected: (f64, f64),
    /// When it was made (`CACurrentMediaTime`): its timestamp, as the device's would be.
    posted: f64,
}

/// Nothing is posted to the window server or to any queue: `-[NSApplication
/// windowWithWindowNumber:]` finds only this app's own windows, and the event goes to a view of
/// that window by a direct `scrollWheel:` call, so it can reach no other window or app.
///
/// Send `cg` (owned; released here) to the window numbered `window_number`, on the main
/// thread, as AppKit sends a device's event once it has been taken from the queue: the probe
/// sees it, then the view under the point (the content view's hit test, as the window's own
/// `sendEvent:` makes it) gets `scrollWheel:`.
///
/// Measured: an event posted to the process (`CGEventPostToPid`) or into its queue
/// (`-[NSApplication postEvent:atStart:]`) arrives with no window (`windowNumber` 0, whatever the
/// event's window fields say), and neither AppKit nor `-[NSWindow sendEvent:]` gives a scroll
/// with no window to any view: GPUI never saw one. So the last step, from the window to its
/// view, is taken here. Everything after it (GPUI's hit test, its wheel listener, its frames) is
/// the real path.
fn to_window(cg: CGEventRef, window_number: isize, expected: (f64, f64)) {
    extern "C" fn on_main(context: *mut c_void) {
        use objc2::runtime::{AnyClass, AnyObject};
        // SAFETY: `context` is the `Handoff` boxed below, taken back once; the event and the
        // window are live Objective-C objects for the length of the calls.
        unsafe {
            let handoff = Box::from_raw(context.cast::<Handoff>());
            let cg = handoff.cg as CGEventRef;
            objc2::rc::autoreleasepool(|_| {
                let (Some(event_class), Some(app_class)) =
                    (AnyClass::get(c"NSEvent"), AnyClass::get(c"NSApplication"))
                else {
                    return;
                };
                let event: *mut AnyObject =
                    objc2::msg_send![event_class, eventWithCGEvent: cg.cast::<CGEventStruct>()];
                if event.is_null() {
                    return;
                }
                photon::platform::macos::macos_input::scroll_probe::see(
                    &*event.cast::<objc2_app_kit::NSEvent>(),
                    Some(handoff.posted),
                );
                let app: *mut AnyObject = objc2::msg_send![app_class, sharedApplication];
                let window: *mut AnyObject =
                    objc2::msg_send![app, windowWithWindowNumber: handoff.window_number];
                if window.is_null() {
                    return;
                }
                // Only an event AppKit reads as windowless, at the point meant, is delivered: one
                // read any other way would land somewhere it was not aimed.
                let at: CGPoint = objc2::msg_send![event, locationInWindow];
                let event_window: *mut AnyObject = objc2::msg_send![event, window];
                if !event_window.is_null()
                    || (at.x - handoff.expected.0).abs() > 0.5
                    || (at.y - handoff.expected.1).abs() > 0.5
                {
                    MISPLACED.fetch_add(1, Ordering::Relaxed);
                    return;
                }
                // The window's own step for a scroll: the view under the point takes it.
                let content: *mut AnyObject = objc2::msg_send![window, contentView];
                let hit: *mut AnyObject = objc2::msg_send![content, hitTest: at];
                if !hit.is_null() {
                    let _: () = objc2::msg_send![hit, scrollWheel: event];
                }
            });
            CFRelease(cg);
        }
    }
    let context = Box::into_raw(Box::new(Handoff {
        cg: cg as usize,
        window_number,
        expected,
        posted: now(),
    }));
    // SAFETY: the main queue lives for the process; `on_main` takes the context back.
    unsafe { dispatch_async_f(&raw const _dispatch_main_q, context.cast(), on_main) };
}

/// Post `plan` on its schedule (a sleep to a millisecond before each event, then a spin).
fn post(
    plan: &[PlannedEvent],
    device: ScrollDevice,
    point: CGPoint,
    expected: (f64, f64),
    window_number: isize,
) {
    let start = Instant::now();
    // Whole points go in the integer fields; what rounding leaves over is carried on.
    let mut carried = 0.0;
    for event in plan {
        let due = start + Duration::from_secs_f64(event.at);
        loop {
            let now = Instant::now();
            if now >= due {
                break;
            }
            let left = due - now;
            if left > Duration::from_millis(1) {
                std::thread::sleep(left - Duration::from_millis(1));
            } else {
                std::hint::spin_loop();
            }
        }
        // SAFETY: CoreGraphics calls on an event this function made and releases.
        unsafe {
            let cg = match device {
                ScrollDevice::Trackpad => {
                    let exact = event.dy + carried;
                    let whole = exact.round();
                    carried = exact - whole;
                    let cg = CGEventCreateScrollWheelEvent2(
                        std::ptr::null(),
                        UNIT_PIXEL,
                        1,
                        whole as i32,
                        0,
                        0,
                    );
                    if cg.is_null() {
                        continue;
                    }
                    CGEventSetIntegerValueField(cg, SCROLL_IS_CONTINUOUS, 1);
                    CGEventSetIntegerValueField(cg, SCROLL_POINT_DELTA_1, whole as i64);
                    CGEventSetDoubleValueField(cg, SCROLL_FIXED_PT_DELTA_1, event.dy);
                    CGEventSetIntegerValueField(cg, SCROLL_PHASE, phase::cg(event.phase));
                    CGEventSetIntegerValueField(
                        cg,
                        SCROLL_MOMENTUM_PHASE,
                        i64::from(event.momentum),
                    );
                    cg
                }
                ScrollDevice::Wheel => {
                    let cg = CGEventCreateScrollWheelEvent2(
                        std::ptr::null(),
                        UNIT_LINE,
                        1,
                        event.dy.round() as i32,
                        0,
                        0,
                    );
                    if cg.is_null() {
                        continue;
                    }
                    cg
                }
            };
            CGEventSetLocation(cg, point);
            // The main thread sends it and releases it.
            to_window(cg, window_number, expected);
        }
    }
}
