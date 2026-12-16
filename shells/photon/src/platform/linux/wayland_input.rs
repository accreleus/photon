//! Game input's Wayland side: this backend's own `wl_pointer` and `wl_keyboard` from the seat, the
//! pointer lock (`zwp_pointer_constraints_v1`), relative motion (`zwp_relative_pointer_v1`) and the
//! compositor's shortcuts inhibited (`zwp_keyboard_shortcuts_inhibit_manager_v1`), on the window's
//! [`WaylandClient`] connection with a queue of its own. No rule lives here: each event becomes a
//! core [`RawInput`] (`InputPlatform::Linux`) for [`super::input::Input`] to route through core's
//! router, as `macos_input.rs` does with its `NSEvent` monitor.
//!
//! ## Why our own pointer and keyboard
//!
//! GPUI's events lose what the wire needs, as on macOS (`macos_input.rs`): no evdev keycode, no
//! left/right modifiers, no pointer delta and no pointer lock. Wayland sends every event of the seat
//! to each `wl_pointer` and `wl_keyboard` object the client made from it while one of its surfaces
//! has that focus, so this module reads the same events GPUI reads, from objects of its own,
//! without taking anything from GPUI. It cannot keep an event from GPUI either: while captured,
//! the window host keeps GPUI's copy from the UI (`linux_app.rs`, the keystroke interceptor and the
//! mouse guard), as the Mac's monitor returning `nil` does.
//!
//! ## Keys
//!
//! `wl_keyboard.key` carries the evdev code itself (XKB's keycode is that plus 8; nothing is
//! subtracted here). Modifier state is kept from the modifier keys seen ([`key_input`], core's
//! `keymap::linux_flags_after`), since Wayland's modifier masks are keymap-relative and side-less.
//!
//! ## Dispatch
//!
//! GPUI's event loop reads the socket for every queue on the display; this queue is dispatched by
//! [`WaylandSeat::dispatch`] (`dispatch_pending`, then a flush), from the main thread: on a timer
//! (`Input`'s pump) and before GPUI acts on an input event (the engaging click, a keystroke), so a
//! press GPUI is handling has already been routed with the capture state it arrived in.
//!
//! ## What the compositor may lack
//!
//! Each protocol is optional. Without pointer constraints or relative pointer there is no lock:
//! game input engages with absolute motion over the picture (core's `EngageMode::NO_POINTER_LOCK`).
//! Without the shortcuts inhibitor the compositor keeps its own shortcuts while captured. Without
//! cursor-shape the cursor hidden for the lock comes back only when GPUI next sets one. Each is
//! logged once.

use std::cell::RefCell;
use std::rc::Rc;

use quasar_client_core::input::{InputPlatform, RawInput};
use quasar_client_core::keymap;
use wayland_client::protocol::wl_keyboard::{self, WlKeyboard};
use wayland_client::protocol::wl_pointer::{self, WlPointer};
use wayland_client::protocol::wl_seat::{self, WlSeat};
use wayland_client::protocol::wl_surface::WlSurface;
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle, WEnum};
use wayland_protocols::wp::cursor_shape::v1::client::{
    wp_cursor_shape_device_v1::{self, WpCursorShapeDeviceV1},
    wp_cursor_shape_manager_v1::WpCursorShapeManagerV1,
};
use wayland_protocols::wp::keyboard_shortcuts_inhibit::zv1::client::{
    zwp_keyboard_shortcuts_inhibit_manager_v1::ZwpKeyboardShortcutsInhibitManagerV1,
    zwp_keyboard_shortcuts_inhibitor_v1::ZwpKeyboardShortcutsInhibitorV1,
};
use wayland_protocols::wp::pointer_constraints::zv1::client::{
    zwp_locked_pointer_v1::{self, ZwpLockedPointerV1},
    zwp_pointer_constraints_v1::{self, ZwpPointerConstraintsV1},
};
use wayland_protocols::wp::relative_pointer::zv1::client::{
    zwp_relative_pointer_manager_v1::ZwpRelativePointerManagerV1,
    zwp_relative_pointer_v1::{self, ZwpRelativePointerV1},
};

use super::wayland::WaylandClient;

/// What the seat's events became, in arrival order, for `Input` to route after the dispatch.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SeatEvent {
    Raw(RawInput),
    /// The compositor ended the lock on its own (a oneshot lock deactivates on focus loss, or the
    /// compositor's own escape from it): capture must follow.
    LockBroken,
}

/// The newest `wl_seat` this module reads (8: `axis_value120`).
const SEAT_VERSION: u32 = 8;

/// One evdev key going down or up, from the shell's Linux flags before it: the flags after it and
/// the raw input for core. A modifier key is a modifier change (its own bit says down or up), a
/// Caps Lock press toggles the lock (its release is nothing: the lock is what core follows), any
/// other key is a key with the flags as they are.
pub fn key_input(flags: u64, code: u32, pressed: bool) -> (u64, Option<RawInput>) {
    let after = keymap::linux_flags_after(flags, code, pressed);
    let platform = InputPlatform::Linux;
    let raw = if code == keymap::KEY_CAPSLOCK {
        pressed.then_some(RawInput::ModifierKey {
            platform,
            keycode: code,
            flags: after,
        })
    } else if keymap::linux_modifier_flag(code).is_some() {
        Some(RawInput::ModifierKey {
            platform,
            keycode: code,
            flags: after,
        })
    } else {
        Some(RawInput::Key {
            platform,
            keycode: code,
            pressed,
            repeat: false,
            flags,
        })
    };
    (after, raw)
}

/// The shell's flags for a keyboard's `enter`: the modifiers among the keys already down (Caps
/// Lock kept as it was), so a chord begun before focus still matches.
pub fn flags_on_enter(flags: u64, keys: &[u32]) -> u64 {
    let held = keys
        .iter()
        .filter_map(|code| keymap::linux_modifier_flag(*code))
        .fold(0, |held, bit| held | bit);
    (flags & keymap::LINUX_FLAG_CAPS_LOCK) | held
}

/// One axis of a `wl_pointer` frame.
#[derive(Debug, Default, Clone, Copy, PartialEq)]
struct AxisFrame {
    /// `axis`: surface pixels (continuous).
    value: f64,
    /// `axis_value120` (v8): 120 per detent.
    value120: Option<i32>,
    /// `axis_discrete` (v5 to 7): detents.
    discrete: Option<i32>,
}

impl AxisFrame {
    /// `(delta, precise)` for core's `Scroll`: detents from a wheel, pixels otherwise.
    fn delta(&self) -> (f64, bool) {
        if let Some(value120) = self.value120 {
            (f64::from(value120) / 120.0, false)
        } else if let Some(discrete) = self.discrete {
            (f64::from(discrete), false)
        } else {
            (self.value, true)
        }
    }
}

/// The scroll of one `wl_pointer` frame, both axes.
#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub struct ScrollFrame {
    horizontal: AxisFrame,
    vertical: AxisFrame,
    touched: bool,
}

impl ScrollFrame {
    fn axis(&mut self, axis: wl_pointer::Axis) -> &mut AxisFrame {
        self.touched = true;
        match axis {
            wl_pointer::Axis::HorizontalScroll => &mut self.horizontal,
            _ => &mut self.vertical,
        }
    }

    pub fn value(&mut self, axis: wl_pointer::Axis, value: f64) {
        self.axis(axis).value += value;
    }

    pub fn value120(&mut self, axis: wl_pointer::Axis, value120: i32) {
        let frame = self.axis(axis);
        frame.value120 = Some(frame.value120.unwrap_or(0) + value120);
    }

    pub fn discrete(&mut self, axis: wl_pointer::Axis, discrete: i32) {
        let frame = self.axis(axis);
        frame.discrete = Some(frame.discrete.unwrap_or(0) + discrete);
    }

    /// The frame's scroll as core's raw input (one event, or one per axis when one is a wheel's
    /// detents and the other a touchpad's pixels), and a fresh frame.
    pub fn take(&mut self) -> Vec<RawInput> {
        let frame = std::mem::take(self);
        if !frame.touched {
            return Vec::new();
        }
        let platform = InputPlatform::Linux;
        let (dx, precise_x) = frame.horizontal.delta();
        let (dy, precise_y) = frame.vertical.delta();
        let scroll = |dx, dy, precise| RawInput::Scroll {
            platform,
            dx,
            dy,
            precise,
        };
        match (dx == 0.0, dy == 0.0) {
            (true, true) => Vec::new(),
            (true, false) => vec![scroll(0.0, dy, precise_y)],
            (false, true) => vec![scroll(dx, 0.0, precise_x)],
            (false, false) if precise_x == precise_y => vec![scroll(dx, dy, precise_x)],
            (false, false) => vec![scroll(dx, 0.0, precise_x), scroll(0.0, dy, precise_y)],
        }
    }
}

/// The queue's state: the seat's objects, the lock, and what the last dispatch read.
pub struct SeatState {
    qh: QueueHandle<SeatState>,
    seat: WlSeat,
    seat_version: u32,
    /// GPUI's window surface, on this connection: what the lock and the inhibitor are for.
    surface: WlSurface,
    pointer: Option<WlPointer>,
    keyboard: Option<WlKeyboard>,
    relative_manager: Option<ZwpRelativePointerManagerV1>,
    relative: Option<ZwpRelativePointerV1>,
    constraints: Option<ZwpPointerConstraintsV1>,
    inhibit_manager: Option<ZwpKeyboardShortcutsInhibitManagerV1>,
    cursor_shape: Option<WpCursorShapeManagerV1>,
    cursor_device: Option<WpCursorShapeDeviceV1>,
    lock: Option<ZwpLockedPointerV1>,
    inhibitor: Option<ZwpKeyboardShortcutsInhibitorV1>,
    /// The serial of the pointer's last `enter`, which `set_cursor` and `set_shape` need.
    enter_serial: Option<u32>,
    /// The shell's Linux modifier flags (`keymap::LINUX_FLAG_*`).
    flags: u64,
    scroll: ScrollFrame,
    out: Vec<SeatEvent>,
}

impl SeatState {
    fn push(&mut self, raw: RawInput) {
        self.out.push(SeatEvent::Raw(raw));
    }

    /// The seat's capabilities: make (or let go of) the pointer, its relative pointer and its
    /// cursor-shape device, and the keyboard.
    fn capabilities(&mut self, capabilities: wl_seat::Capability) {
        let qh = self.qh.clone();
        let has_pointer = capabilities.contains(wl_seat::Capability::Pointer);
        if has_pointer && self.pointer.is_none() {
            let pointer = self.seat.get_pointer(&qh, ());
            self.relative = self
                .relative_manager
                .as_ref()
                .map(|manager| manager.get_relative_pointer(&pointer, &qh, ()));
            self.cursor_device = self
                .cursor_shape
                .as_ref()
                .map(|manager| manager.get_pointer(&pointer, &qh, ()));
            self.pointer = Some(pointer);
        } else if !has_pointer {
            self.drop_lock();
            if let Some(relative) = self.relative.take() {
                relative.destroy();
            }
            if let Some(device) = self.cursor_device.take() {
                device.destroy();
            }
            if let Some(pointer) = self.pointer.take() {
                if self.seat_version >= 3 {
                    pointer.release();
                }
            }
            self.enter_serial = None;
        }
        let has_keyboard = capabilities.contains(wl_seat::Capability::Keyboard);
        if has_keyboard && self.keyboard.is_none() {
            self.keyboard = Some(self.seat.get_keyboard(&qh, ()));
        } else if !has_keyboard {
            if let Some(keyboard) = self.keyboard.take() {
                if self.seat_version >= 3 {
                    keyboard.release();
                }
            }
            self.flags &= keymap::LINUX_FLAG_CAPS_LOCK;
        }
    }

    /// Whether a lock can be had: pointer constraints, relative motion and a pointer.
    fn can_lock(&self) -> bool {
        self.constraints.is_some() && self.relative_manager.is_some()
    }

    fn lock(&mut self) {
        if self.lock.is_none() {
            if let (Some(constraints), Some(pointer)) = (&self.constraints, &self.pointer) {
                // Oneshot, as the Mac's lock is one per engage: focus loss releases capture there,
                // so a lock that comes back by itself on refocus would be a capture nobody asked
                // for. The compositor ending it is followed (`LockBroken`).
                self.lock = Some(constraints.lock_pointer(
                    &self.surface,
                    pointer,
                    None,
                    zwp_pointer_constraints_v1::Lifetime::Oneshot,
                    &self.qh,
                    (),
                ));
            }
        }
        self.hide_cursor();
        if self.inhibitor.is_none() {
            self.inhibitor = self
                .inhibit_manager
                .as_ref()
                .map(|manager| manager.inhibit_shortcuts(&self.surface, &self.seat, &self.qh, ()));
        }
    }

    fn unlock(&mut self) {
        self.drop_lock();
        if let Some(inhibitor) = self.inhibitor.take() {
            inhibitor.destroy();
        }
        self.show_cursor();
    }

    fn drop_lock(&mut self) {
        if let Some(lock) = self.lock.take() {
            lock.destroy();
        }
    }

    fn hide_cursor(&self) {
        if let (Some(pointer), Some(serial)) = (&self.pointer, self.enter_serial) {
            pointer.set_cursor(serial, None, 0, 0);
        }
    }

    /// The default cursor back (cursor-shape), where GPUI would put its arrow. GPUI's own cursor
    /// style takes over again at its next change.
    fn show_cursor(&self) {
        if let (Some(device), Some(serial)) = (&self.cursor_device, self.enter_serial) {
            device.set_shape(serial, wp_cursor_shape_device_v1::Shape::Default);
        }
    }
}

/// The window's seat for game input: this backend's queue on the window's connection.
pub struct WaylandSeat {
    client: Rc<WaylandClient>,
    queue: RefCell<EventQueue<SeatState>>,
    state: RefCell<SeatState>,
}

/// Log a missing protocol (once per window's seat, so once per run).
fn missing(what: &str, consequence: &str) {
    crate::log_line!("photon: the compositor has no {what}: {consequence}");
}

impl WaylandSeat {
    /// Bind the seat and the input protocols on `client`'s connection, or why not (no seat).
    pub fn new(client: Rc<WaylandClient>) -> Result<Self, String> {
        let queue = client.connection().new_event_queue::<SeatState>();
        let qh = queue.handle();
        let globals = client.globals();
        let seat: WlSeat = globals
            .bind(&qh, 1..=SEAT_VERSION, ())
            .map_err(|error| format!("no wl_seat: {error}"))?;
        let seat_version = seat.version();
        let constraints: Option<ZwpPointerConstraintsV1> = globals.bind(&qh, 1..=1, ()).ok();
        let relative_manager: Option<ZwpRelativePointerManagerV1> =
            globals.bind(&qh, 1..=1, ()).ok();
        let inhibit_manager: Option<ZwpKeyboardShortcutsInhibitManagerV1> =
            globals.bind(&qh, 1..=1, ()).ok();
        let cursor_shape: Option<WpCursorShapeManagerV1> = globals.bind(&qh, 1..=1, ()).ok();
        if constraints.is_none() {
            missing(
                "zwp_pointer_constraints_v1",
                "no pointer lock; game input sends absolute motion over the picture",
            );
        }
        if relative_manager.is_none() {
            missing(
                "zwp_relative_pointer_manager_v1",
                "no relative motion; game input sends absolute motion over the picture",
            );
        }
        if inhibit_manager.is_none() {
            missing(
                "zwp_keyboard_shortcuts_inhibit_manager_v1",
                "the compositor keeps its shortcuts while input is captured",
            );
        }
        if cursor_shape.is_none() {
            missing(
                "wp_cursor_shape_manager_v1",
                "the cursor hidden for the lock comes back when the app next sets one",
            );
        }
        let state = SeatState {
            qh,
            seat,
            seat_version,
            surface: client.window_surface().clone(),
            pointer: None,
            keyboard: None,
            relative_manager,
            relative: None,
            constraints,
            inhibit_manager,
            cursor_shape,
            cursor_device: None,
            lock: None,
            inhibitor: None,
            enter_serial: None,
            flags: 0,
            scroll: ScrollFrame::default(),
            out: Vec::new(),
        };
        let _ = client.connection().flush();
        Ok(WaylandSeat {
            client,
            queue: RefCell::new(queue),
            state: RefCell::new(state),
        })
    }

    /// Whether the compositor can lock the pointer for relative motion.
    pub fn can_lock(&self) -> bool {
        self.state.borrow().can_lock()
    }

    /// Dispatch what GPUI's reads queued for this queue, and hand back what it became. Empty when
    /// re-entered (the queue is being dispatched already).
    pub fn dispatch(&self) -> Vec<SeatEvent> {
        let (Ok(mut queue), Ok(mut state)) =
            (self.queue.try_borrow_mut(), self.state.try_borrow_mut())
        else {
            return Vec::new();
        };
        if let Err(error) = queue.dispatch_pending(&mut state) {
            static SAID: std::sync::Once = std::sync::Once::new();
            SAID.call_once(|| crate::log_line!("photon: the input queue failed: {error}"));
        }
        let _ = self.client.connection().flush();
        std::mem::take(&mut state.out)
    }

    /// Lock the pointer on the window's surface, hide the cursor and inhibit the compositor's
    /// shortcuts (each where the compositor has it).
    pub fn lock(&self) {
        if let Ok(mut state) = self.state.try_borrow_mut() {
            state.lock();
        }
        let _ = self.client.connection().flush();
    }

    /// Undo [`Self::lock`].
    pub fn unlock(&self) {
        if let Ok(mut state) = self.state.try_borrow_mut() {
            state.unlock();
        }
        let _ = self.client.connection().flush();
    }
}

impl Drop for WaylandSeat {
    fn drop(&mut self) {
        if let Ok(mut state) = self.state.try_borrow_mut() {
            state.unlock();
        }
        let _ = self.client.connection().flush();
    }
}

impl Dispatch<WlSeat, ()> for SeatState {
    fn event(
        state: &mut Self,
        _: &WlSeat,
        event: wl_seat::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_seat::Event::Capabilities {
            capabilities: WEnum::Value(capabilities),
        } = event
        {
            state.capabilities(capabilities);
        }
    }
}

impl Dispatch<WlPointer, ()> for SeatState {
    fn event(
        state: &mut Self,
        _: &WlPointer,
        event: wl_pointer::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_pointer::Event::Enter {
                serial,
                surface_x,
                surface_y,
                ..
            } => {
                state.enter_serial = Some(serial);
                // The lock's cursor stays hidden over the surface (a lock made before the pointer
                // came in takes effect now).
                if state.lock.is_some() {
                    state.hide_cursor();
                }
                state.push(RawInput::PointerPosition {
                    x: surface_x,
                    y: surface_y,
                });
            }
            wl_pointer::Event::Leave { .. } => {}
            wl_pointer::Event::Motion {
                surface_x,
                surface_y,
                ..
            } => state.push(RawInput::PointerPosition {
                x: surface_x,
                y: surface_y,
            }),
            wl_pointer::Event::Button {
                button,
                state: button_state,
                ..
            } => state.push(RawInput::Button {
                platform: InputPlatform::Linux,
                button: i64::from(button),
                pressed: button_state == WEnum::Value(wl_pointer::ButtonState::Pressed),
            }),
            wl_pointer::Event::Axis {
                axis: WEnum::Value(axis),
                value,
                ..
            } => {
                state.scroll.value(axis, value);
                // Before v5 there are no frames: each axis event is its own.
                if state.seat_version < 5 {
                    for raw in state.scroll.take() {
                        state.push(raw);
                    }
                }
            }
            wl_pointer::Event::AxisDiscrete {
                axis: WEnum::Value(axis),
                discrete,
            } => state.scroll.discrete(axis, discrete),
            wl_pointer::Event::AxisValue120 {
                axis: WEnum::Value(axis),
                value120,
            } => state.scroll.value120(axis, value120),
            wl_pointer::Event::Frame => {
                for raw in state.scroll.take() {
                    state.push(raw);
                }
            }
            _ => {}
        }
    }
}

impl Dispatch<WlKeyboard, ()> for SeatState {
    fn event(
        state: &mut Self,
        _: &WlKeyboard,
        event: wl_keyboard::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            // The keymap's fd is closed as the event drops: keys are read as evdev codes.
            wl_keyboard::Event::Enter { keys, .. } => {
                let keys: Vec<u32> = keys
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .map(|chunk| u32::from_ne_bytes(*chunk))
                    .collect();
                state.flags = flags_on_enter(state.flags, &keys);
            }
            wl_keyboard::Event::Leave { .. } => {
                state.flags &= keymap::LINUX_FLAG_CAPS_LOCK;
            }
            wl_keyboard::Event::Key {
                key,
                state: WEnum::Value(key_state),
                ..
            } => {
                let pressed = match key_state {
                    wl_keyboard::KeyState::Pressed => true,
                    wl_keyboard::KeyState::Released => false,
                    // v10's compositor repeat: the host repeats on its own.
                    _ => return,
                };
                let (flags, raw) = key_input(state.flags, key, pressed);
                state.flags = flags;
                if let Some(raw) = raw {
                    state.push(raw);
                }
            }
            _ => {}
        }
    }
}

impl Dispatch<ZwpRelativePointerV1, ()> for SeatState {
    fn event(
        state: &mut Self,
        _: &ZwpRelativePointerV1,
        event: zwp_relative_pointer_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let zwp_relative_pointer_v1::Event::RelativeMotion {
            dx_unaccel,
            dy_unaccel,
            ..
        } = event
        {
            // Unaccelerated: the game applies its own sensitivity.
            state.push(RawInput::PointerDelta {
                dx: dx_unaccel,
                dy: dy_unaccel,
            });
        }
    }
}

impl Dispatch<ZwpLockedPointerV1, ()> for SeatState {
    fn event(
        state: &mut Self,
        lock: &ZwpLockedPointerV1,
        event: zwp_locked_pointer_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if state.lock.as_ref() != Some(lock) {
            return;
        }
        match event {
            zwp_locked_pointer_v1::Event::Locked => {
                crate::input_trace::line(format_args!("wayland: pointer locked"));
            }
            zwp_locked_pointer_v1::Event::Unlocked => {
                // A oneshot lock is spent once deactivated: destroy it and let capture follow.
                crate::input_trace::line(format_args!("wayland: the compositor ended the lock"));
                state.drop_lock();
                state.out.push(SeatEvent::LockBroken);
            }
            _ => {}
        }
    }
}

wayland_client::delegate_noop!(SeatState: ignore ZwpPointerConstraintsV1);
wayland_client::delegate_noop!(SeatState: ignore ZwpRelativePointerManagerV1);
wayland_client::delegate_noop!(SeatState: ignore ZwpKeyboardShortcutsInhibitManagerV1);
wayland_client::delegate_noop!(SeatState: ignore ZwpKeyboardShortcutsInhibitorV1);
wayland_client::delegate_noop!(SeatState: ignore WpCursorShapeManagerV1);
wayland_client::delegate_noop!(SeatState: ignore WpCursorShapeDeviceV1);

#[cfg(test)]
mod tests {
    use super::*;
    use quasar_client_core::keymap::{
        LINUX_FLAG_CAPS_LOCK, LINUX_FLAG_LEFT_CONTROL, LINUX_FLAG_RIGHT_ALT,
    };

    #[test]
    fn a_key_is_its_evdev_code_with_the_flags_as_they_are() {
        let (flags, raw) = key_input(LINUX_FLAG_LEFT_CONTROL, 30, true);
        assert_eq!(flags, LINUX_FLAG_LEFT_CONTROL);
        assert_eq!(
            raw,
            Some(RawInput::Key {
                platform: InputPlatform::Linux,
                keycode: 30,
                pressed: true,
                repeat: false,
                flags: LINUX_FLAG_LEFT_CONTROL,
            })
        );
    }

    #[test]
    fn a_modifier_is_a_modifier_change_with_the_flags_after_it() {
        let (flags, raw) = key_input(0, 100, true); // right Alt
        assert_eq!(flags, LINUX_FLAG_RIGHT_ALT);
        assert_eq!(
            raw,
            Some(RawInput::ModifierKey {
                platform: InputPlatform::Linux,
                keycode: 100,
                flags: LINUX_FLAG_RIGHT_ALT,
            })
        );
        let (flags, _) = key_input(flags, 100, false);
        assert_eq!(flags, 0);
    }

    #[test]
    fn caps_lock_is_a_change_on_its_press_only() {
        let (flags, raw) = key_input(0, 58, true);
        assert_eq!(flags, LINUX_FLAG_CAPS_LOCK);
        assert!(matches!(
            raw,
            Some(RawInput::ModifierKey { keycode: 58, .. })
        ));
        let (flags, raw) = key_input(flags, 58, false);
        assert_eq!((flags, raw), (LINUX_FLAG_CAPS_LOCK, None));
    }

    #[test]
    fn enter_takes_the_modifiers_already_down_and_keeps_caps_lock() {
        let flags = flags_on_enter(LINUX_FLAG_CAPS_LOCK | LINUX_FLAG_RIGHT_ALT, &[29, 30]);
        assert_eq!(flags, LINUX_FLAG_CAPS_LOCK | LINUX_FLAG_LEFT_CONTROL);
    }

    #[test]
    fn a_wheel_notch_is_a_detent_and_a_touchpad_is_pixels() {
        use wl_pointer::Axis::{HorizontalScroll, VerticalScroll};
        let scroll = |dx, dy, precise| RawInput::Scroll {
            platform: InputPlatform::Linux,
            dx,
            dy,
            precise,
        };
        let mut frame = ScrollFrame::default();
        assert!(frame.take().is_empty(), "an empty frame is no scroll");
        // v8: value120 with its axis value (15 px, which is not used).
        frame.value120(VerticalScroll, 120);
        frame.value(VerticalScroll, 15.0);
        assert_eq!(frame.take(), vec![scroll(0.0, 1.0, false)]);
        // A high-resolution wheel's half notch.
        frame.value120(VerticalScroll, -60);
        assert_eq!(frame.take(), vec![scroll(0.0, -0.5, false)]);
        // v5 to 7: discrete.
        frame.discrete(HorizontalScroll, 2);
        frame.value(HorizontalScroll, 30.0);
        assert_eq!(frame.take(), vec![scroll(2.0, 0.0, false)]);
        // A touchpad: continuous pixels on both axes, fractions kept.
        frame.value(VerticalScroll, 3.5);
        frame.value(HorizontalScroll, -1.25);
        assert_eq!(frame.take(), vec![scroll(-1.25, 3.5, true)]);
        // Mixed: one event per axis.
        frame.value120(VerticalScroll, 120);
        frame.value(HorizontalScroll, 4.0);
        assert_eq!(
            frame.take(),
            vec![scroll(4.0, 0.0, true), scroll(0.0, 1.0, false)]
        );
        // A frame whose axes cancel out sends nothing.
        frame.value(VerticalScroll, 0.0);
        assert!(frame.take().is_empty());
    }
}
