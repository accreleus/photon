//! The macOS glue for game input: an `NSEvent` local monitor that reads keys, modifiers, pointer
//! deltas, buttons and scroll, and the pointer lock. No rule lives here: each event becomes a
//! core [`RawInput`] and [`crate::game_input::GameInput`] says whether the UI may still see it.
//!
//! ## Why a monitor and not GPUI's events
//!
//! GPUI's events lose what the wire needs (checked in the fork, `sotf-3rdparties` 233ef4e,
//! `gpui/crates/gpui/src`):
//!
//! - `KeyDownEvent` / `KeyUpEvent` carry a `Keystroke` (`platform/keystroke.rs:18`): the layout's
//!   character (`key`, `key_char`) and side-less modifiers, no hardware keycode. The wire wants
//!   evdev codes, which are positional; a character cannot give them back on a non-US layout.
//! - `ModifiersChangedEvent` (`interactive.rs:115`) carries side-less `Modifiers`: left and right
//!   Shift, Control, Option and Command cannot be told apart.
//! - `MouseMoveEvent` (`interactive.rs:547`) has a window position only, no delta, and the
//!   platform has no pointer lock; a locked cursor stops moving, so positions stop changing while
//!   the game still needs motion.
//!
//! So the shell does what the Swift client did (`InputCapture.swift:82-118`): a **local** monitor
//! (`addLocalMonitorForEventsMatchingMask:handler:`) sees every event AppKit delivers to this app,
//! before the window does, and returning `nil` keeps it from GPUI. A local monitor sees only this
//! app's own events and needs no Accessibility or Input Monitoring permission (a global monitor
//! would). Events read: `keyCode`, `isARepeat`, `modifierFlags`, `deltaX/Y`, `buttonNumber`,
//! `scrollingDeltaX/Y` + `hasPreciseScrollingDeltas`, as `shells/macos` reads them.
//!
//! ## Pointer lock
//!
//! [`CursorLock`]: `CGWarpMouseCursorPosition` to the picture's centre, then
//! `CGAssociateMouseAndMouseCursorPosition(false)` so the cursor stays put while `deltaX/Y` keep
//! arriving, and `NSCursor.hide`; undone in reverse. The Swift client's calls
//! (`InputCapture.swift:473-478`, `:527-538`). None of them needs a permission.

use std::ptr::NonNull;

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::MainThreadMarker;
use objc2_app_kit::{NSCursor, NSEvent, NSEventMask, NSEventType, NSScreen, NSWindow};
use objc2_core_foundation::CGPoint;
use quasar_client_core::input::{InputPlatform, RawInput};
use quasar_client_core::input_capture::Disposition;

use crate::game_input::PointerLock;

#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    /// `CGWarpMouseCursorPosition`, Quartz global coordinates (top-left of the main display).
    fn CGWarpMouseCursorPosition(new_cursor_position: CGPoint) -> i32;
    /// `CGAssociateMouseAndMouseCursorPosition`; `boolean_t` is an `int` on Apple silicon.
    fn CGAssociateMouseAndMouseCursorPosition(connected: i32) -> i32;
}

/// One `NSEvent` as core's raw input, or `None` for an event game input does not read.
pub fn raw_input(event: &NSEvent) -> Option<RawInput> {
    let platform = InputPlatform::Macos;
    let kind = event.r#type();
    let flags = event.modifierFlags().0 as u64;
    let raw = match kind {
        NSEventType::KeyDown | NSEventType::KeyUp => {
            let pressed = kind == NSEventType::KeyDown;
            RawInput::Key {
                platform,
                keycode: u32::from(event.keyCode()),
                pressed,
                repeat: pressed && event.isARepeat(),
                flags,
            }
        }
        NSEventType::FlagsChanged => RawInput::ModifierKey {
            platform,
            keycode: u32::from(event.keyCode()),
            flags,
        },
        NSEventType::MouseMoved
        | NSEventType::LeftMouseDragged
        | NSEventType::RightMouseDragged
        | NSEventType::OtherMouseDragged => RawInput::PointerDelta {
            dx: event.deltaX(),
            dy: event.deltaY(),
        },
        NSEventType::LeftMouseDown | NSEventType::RightMouseDown | NSEventType::OtherMouseDown => {
            RawInput::Button {
                platform,
                button: event.buttonNumber() as i64,
                pressed: true,
            }
        }
        NSEventType::LeftMouseUp | NSEventType::RightMouseUp | NSEventType::OtherMouseUp => {
            RawInput::Button {
                platform,
                button: event.buttonNumber() as i64,
                pressed: false,
            }
        }
        NSEventType::ScrollWheel => RawInput::Scroll {
            platform,
            dx: event.scrollingDeltaX(),
            dy: event.scrollingDeltaY(),
            precise: event.hasPreciseScrollingDeltas(),
        },
        _ => return None,
    };
    Some(raw)
}

/// What the automation driver's `scroll_trace` reads of each scroll event the monitor sees
/// (feature `automation`): its phases, deltas and times, before GPUI gets it. Main thread only.
#[cfg(feature = "automation")]
pub mod scroll_probe {
    use std::cell::RefCell;

    use objc2_app_kit::{NSEvent, NSEventType};

    use crate::automation::scroll_trace::SeenEvent;

    type Probe = Box<dyn FnMut(SeenEvent)>;

    thread_local! {
        static PROBE: RefCell<Option<Probe>> = const { RefCell::new(None) };
    }

    /// Hand every scroll event from now on to `probe`, or stop (`None`).
    pub fn set(probe: Option<Probe>) {
        PROBE.with(|slot| *slot.borrow_mut() = probe);
    }

    /// `posted`: when a synthetic event was made, for one whose own timestamp is not on
    /// `CACurrentMediaTime`'s clock (`+[NSEvent eventWithCGEvent:]`).
    pub fn see(event: &NSEvent, posted: Option<f64>) {
        if event.r#type() != NSEventType::ScrollWheel {
            return;
        }
        PROBE.with(|slot| {
            if let Some(probe) = slot.borrow_mut().as_mut() {
                probe(SeenEvent {
                    seen: objc2_quartz_core::CACurrentMediaTime(),
                    stamp: posted.unwrap_or_else(|| event.timestamp()),
                    dy: event.scrollingDeltaY(),
                    precise: event.hasPreciseScrollingDeltas(),
                    phase: event.phase().0 as u64,
                    momentum: event.momentumPhase().0 as u64,
                    location: (event.locationInWindow().x, event.locationInWindow().y),
                    window: event.windowNumber(),
                });
            }
        });
    }
}

/// The installed local monitor. Removed on drop.
pub struct EventMonitor {
    token: Retained<AnyObject>,
}

impl EventMonitor {
    /// Install a local monitor for the events game input reads. `route` answers for each one;
    /// [`Disposition::Swallow`] keeps it from the window (and so from GPUI).
    pub fn install(route: impl Fn(RawInput) -> Disposition + 'static) -> Option<Self> {
        let mask = NSEventMask::KeyDown
            | NSEventMask::KeyUp
            | NSEventMask::FlagsChanged
            | NSEventMask::MouseMoved
            | NSEventMask::LeftMouseDown
            | NSEventMask::LeftMouseUp
            | NSEventMask::LeftMouseDragged
            | NSEventMask::RightMouseDown
            | NSEventMask::RightMouseUp
            | NSEventMask::RightMouseDragged
            | NSEventMask::OtherMouseDown
            | NSEventMask::OtherMouseUp
            | NSEventMask::OtherMouseDragged
            | NSEventMask::ScrollWheel;
        let block = RcBlock::new(move |event: NonNull<NSEvent>| -> *mut NSEvent {
            // SAFETY: AppKit hands the monitor a live event for the duration of the call.
            let native = unsafe { event.as_ref() };
            #[cfg(feature = "automation")]
            scroll_probe::see(native, None);
            match raw_input(native) {
                Some(raw) if route(raw) == Disposition::Swallow => std::ptr::null_mut(),
                _ => event.as_ptr(),
            }
        });
        // SAFETY: the handler returns the event it was given or null, as the API requires.
        let token = unsafe { NSEvent::addLocalMonitorForEventsMatchingMask_handler(mask, &block) }?;
        Some(EventMonitor { token })
    }
}

impl Drop for EventMonitor {
    fn drop(&mut self) {
        // SAFETY: `token` is the object `addLocalMonitor…` returned.
        unsafe { NSEvent::removeMonitor(&self.token) };
    }
}

/// The real pointer lock, for the window `window`.
pub struct CursorLock {
    window: Retained<NSWindow>,
    mtm: MainThreadMarker,
    hidden: bool,
}

impl CursorLock {
    pub fn new(window: Retained<NSWindow>, mtm: MainThreadMarker) -> Self {
        CursorLock {
            window,
            mtm,
            hidden: false,
        }
    }

    /// A GPUI window point (top-left origin, points; GPUI's content view fills the window,
    /// title bar included, because the title bar is transparent) in Quartz global coordinates.
    fn to_global(&self, (x, y): (f64, f64)) -> Option<CGPoint> {
        let frame = self.window.frame();
        let primary_height = NSScreen::screens(self.mtm)
            .firstObject()?
            .frame()
            .size
            .height;
        let cocoa_y = frame.origin.y + frame.size.height - y;
        Some(CGPoint {
            x: frame.origin.x + x,
            y: primary_height - cocoa_y,
        })
    }
}

impl PointerLock for CursorLock {
    fn lock(&mut self, center: Option<(f64, f64)>) {
        if let Some(point) = center.and_then(|center| self.to_global(center)) {
            // SAFETY: plain CoreGraphics calls with a valid point.
            unsafe { CGWarpMouseCursorPosition(point) };
        }
        // A crash or force-quit from here on leaves the system cursor dissociated and hidden: no
        // in-process guard (this type's `Drop` included) runs then, so nothing here can undo it.
        // SAFETY: as above.
        unsafe { CGAssociateMouseAndMouseCursorPosition(0) };
        if !self.hidden {
            NSCursor::hide();
            self.hidden = true;
        }
    }

    fn unlock(&mut self) {
        // SAFETY: plain CoreGraphics call.
        unsafe { CGAssociateMouseAndMouseCursorPosition(1) };
        if self.hidden {
            NSCursor::unhide();
            self.hidden = false;
        }
    }
}
