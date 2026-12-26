//! What the activity's input queue holds besides touch: controllers, a mouse and hardware keys.
//!
//! Every event of the window comes through one queue, whatever device made it. This module says
//! where each goes, by the event's source ([`motion_route`], [`is_system_key`]), turns a mouse's
//! events into steps ([`Mouse`]), and offers what a game could want to the host's consumer before
//! GPUI sees it ([`set_consumer`], [`offer`]). What the consumer leaves goes to GPUI, and what GPUI
//! has no use for goes back to Android unhandled, so the volume keys work.
//!
//! Pure, plain numbers in and out, so its tests run on any host. `android::jni` reads the native
//! events and performs what is decided here.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::sync::Mutex;

/// `android.view.InputDevice.SOURCE_*`, whole: the low byte is the class.
pub const SOURCE_CLASS_POINTER: u32 = 0x0000_0002;
pub const SOURCE_MOUSE: u32 = 0x0000_2002;
pub const SOURCE_MOUSE_RELATIVE: u32 = 0x0002_0004;
pub const SOURCE_TOUCHPAD: u32 = 0x0010_0008;
pub const SOURCE_JOYSTICK: u32 = 0x0100_0010;

/// The joystick axes a controller is read by (`MotionEvent.AXIS_*`): X, Y, Z, RX, RY, RZ, HAT_X,
/// HAT_Y, LTRIGGER, RTRIGGER, GAS and BRAKE.
pub const PAD_AXES: [i32; 12] = [0, 1, 11, 12, 13, 14, 15, 16, 17, 18, 22, 23];

/// Where a motion event goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MotionRoute {
    /// A finger or a stylus.
    Touch,
    /// A mouse with its cursor showing.
    Mouse,
    /// A mouse the window has captured: its positions are deltas.
    MouseRelative,
    /// A touchpad the window has captured.
    Touchpad,
    /// A controller's sticks, triggers and hat.
    Pad,
    /// Nothing here reads it; Android may.
    Unhandled,
}

/// Where a motion event with `source` goes.
pub fn motion_route(source: u32) -> MotionRoute {
    let from = |wanted: u32| source & wanted == wanted;
    if from(SOURCE_JOYSTICK) {
        MotionRoute::Pad
    } else if from(SOURCE_MOUSE_RELATIVE) {
        MotionRoute::MouseRelative
    } else if from(SOURCE_TOUCHPAD) {
        MotionRoute::Touchpad
    } else if from(SOURCE_MOUSE) {
        MotionRoute::Mouse
    } else if from(SOURCE_CLASS_POINTER) {
        MotionRoute::Touch
    } else {
        MotionRoute::Unhandled
    }
}

/// Whether `code` (`KeyEvent.KEYCODE_*`) is the system's to act on, whatever has the focus: calls,
/// volume, power, the camera, media, brightness, sleep, assistants, app switching. Back and Menu
/// are not among them: the app answers those.
pub fn is_system_key(code: i32) -> bool {
    matches!(
        code,
        3 // HOME
        | 5 | 6 // CALL, ENDCALL
        | 24..=27 // VOLUME_UP, VOLUME_DOWN, POWER, CAMERA
        | 79 | 80 // HEADSETHOOK, FOCUS
        | 83..=91 // NOTIFICATION, SEARCH, MEDIA_PLAY_PAUSE to MEDIA_FAST_FORWARD, MUTE
        | 126..=130 // MEDIA_PLAY to MEDIA_RECORD
        | 164 // VOLUME_MUTE
        | 187 // APP_SWITCH
        | 204 // LANGUAGE_SWITCH
        | 219..=224 // ASSIST, BRIGHTNESS_*, MEDIA_AUDIO_TRACK, SLEEP, WAKEUP
        | 231 // VOICE_ASSIST
        | 272..=275 // MEDIA_SKIP_*, MEDIA_STEP_*
        | 276 // SOFT_SLEEP
        | 280..=283 // SYSTEM_NAVIGATION_*
        | 284 // ALL_APPS
    )
}

/// `KeyEvent.KEYCODE_BACK`.
const KEYCODE_BACK: i32 = 4;

/// Who a key event is for, before any consumer or GPUI sees it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyRoute {
    /// Android acts on it ([`is_system_key`]).
    System,
    /// Nobody: taken, and nothing done.
    Nobody,
    App,
}

/// Who the key event of `code` is for. A Back held down is one Back: each of its
/// repeats would go back another screen, and out of the app at the first.
pub fn key_route(code: i32, repeat: bool) -> KeyRoute {
    if is_system_key(code) {
        KeyRoute::System
    } else if code == KEYCODE_BACK && repeat {
        KeyRoute::Nobody
    } else {
        KeyRoute::App
    }
}

/// Whether `code` is a key that only modifies others or is a lock.
pub fn is_modifier_key(code: i32) -> bool {
    matches!(code, 57..=60 | 113..=119 | 143)
}

/// Whether a key that went to GPUI was of any use there: it has a name GPUI knows (`named`), types
/// a character, or modifies another. Any other is reported unhandled, for Android to act on.
pub fn gpui_takes_key(code: i32, named: bool, unicode: u32) -> bool {
    named || unicode != 0 || is_modifier_key(code)
}

/// What a mouse's motion event was.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MouseAction {
    /// The event that carries the motion: a move, a hover, or the press or lift that starts or
    /// ends a drag.
    Motion,
    /// One button's own event, sent beside a [`MouseAction::Motion`] with the same position, or
    /// the same delta over again.
    Button,
    Scroll,
    /// The gesture was taken away: every button is up.
    Cancel,
}

/// One of a mouse's motion events.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MouseSample {
    pub action: MouseAction,
    /// `x` and `y` are how far it moved, not where it is.
    pub relative: bool,
    /// Physical pixels.
    pub x: f32,
    pub y: f32,
    /// `MotionEvent.getButtonState()`.
    pub buttons: u32,
    /// `AXIS_HSCROLL` and `AXIS_VSCROLL`: notches, right and up positive.
    pub scroll: (f32, f32),
}

/// One thing a mouse did.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum MouseStep {
    MovedTo {
        x: f32,
        y: f32,
    },
    MovedBy {
        dx: f32,
        dy: f32,
    },
    /// One `MotionEvent.BUTTON_*` bit.
    Button {
        button: u32,
        pressed: bool,
    },
    Scrolled {
        right: f32,
        up: f32,
    },
}

/// Where an event stands in its gesture.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GesturePhase {
    /// `ACTION_DOWN`.
    Start,
    /// `ACTION_UP` or `ACTION_CANCEL`.
    End,
    /// Anything else, a hover included.
    Other,
}

/// The buttons a mouse can hold (`BUTTON_PRIMARY` to `BUTTON_FORWARD`); a stylus has others.
const MOUSE_BUTTONS: u32 = 0b1_1111;

/// Follows a mouse from its events. Buttons come from what each event says is held rather than from
/// the button events, so one that went elsewhere leaves none down.
#[derive(Debug, Default)]
pub struct Mouse {
    buttons: u32,
    position: Option<(f32, f32)>,
    /// A gesture no button makes is under way.
    touching: bool,
}

impl Mouse {
    /// Where the cursor was last, physical pixels.
    pub fn position(&self) -> (f32, f32) {
        self.position.unwrap_or_default()
    }

    /// The buttons it holds (`MotionEvent.BUTTON_*`).
    pub fn buttons(&self) -> u32 {
        self.buttons
    }

    /// Whether an event of a mouse's source is a touch: it belongs to a gesture that began with no
    /// button down, as a touchpad's two-finger scroll does and `adb shell input mouse tap`. A
    /// mouse's own press always says its button.
    pub fn touches(&mut self, phase: GesturePhase, buttons: u32) -> bool {
        match phase {
            GesturePhase::Start => {
                self.touching = buttons & MOUSE_BUTTONS == 0;
                self.touching
            }
            GesturePhase::End => std::mem::take(&mut self.touching),
            GesturePhase::Other => self.touching,
        }
    }

    /// What `sample` did, in order: the motion, then the buttons, then the wheel.
    pub fn steps(&mut self, sample: MouseSample) -> Vec<MouseStep> {
        let mut steps = Vec::new();
        if sample.relative {
            // A button event repeats the delta of the motion event it comes with.
            if sample.action == MouseAction::Motion && (sample.x != 0.0 || sample.y != 0.0) {
                steps.push(MouseStep::MovedBy {
                    dx: sample.x,
                    dy: sample.y,
                });
            }
        } else if self.position != Some((sample.x, sample.y)) {
            self.position = Some((sample.x, sample.y));
            steps.push(MouseStep::MovedTo {
                x: sample.x,
                y: sample.y,
            });
        }
        let held = match sample.action {
            MouseAction::Cancel => 0,
            _ => sample.buttons & MOUSE_BUTTONS,
        };
        let changed = held ^ self.buttons;
        for bit in 0..MOUSE_BUTTONS.count_ones() {
            let button = 1 << bit;
            if changed & button != 0 {
                steps.push(MouseStep::Button {
                    button,
                    pressed: held & button != 0,
                });
            }
        }
        self.buttons = held;
        let (right, up) = sample.scroll;
        if sample.action == MouseAction::Scroll && (right != 0.0 || up != 0.0) {
            steps.push(MouseStep::Scrolled { right, up });
        }
        steps
    }
}

/// An `InputDevice` as the activity read it.
#[derive(Debug, Clone, PartialEq)]
pub struct InputDevice {
    pub id: i32,
    /// `getDescriptor()`: the same when the hardware comes back.
    pub descriptor: String,
    pub sources: u32,
    pub keyboard_type: i32,
    /// `hasKeys(KEYCODE_BUTTON_A)`.
    pub face_buttons: bool,
    /// Its joystick axes: axis, minimum, maximum and flat.
    pub axes: Vec<(i32, f32, f32, f32)>,
}

/// An event offered to the host's consumer.
#[derive(Debug, Clone, PartialEq)]
pub enum RawInput {
    /// An input device appeared or changed. Every device is described, keyboards and touch screens
    /// included; which are controllers is the consumer's to say.
    Device(InputDevice),
    DeviceGone(i32),
    /// A controller's axes ([`PAD_AXES`]), as they are now.
    PadMotion {
        device: i32,
        axes: [(i32, f32); PAD_AXES.len()],
    },
    /// Android took a controller's motion away (`ACTION_CANCEL`, as the window loses the focus).
    /// The event still carries where the sticks were.
    PadCancel(i32),
    Key {
        device: i32,
        source: u32,
        code: i32,
        /// `getScanCode()`: the key's place on the keyboard, Linux's own code for it, whatever
        /// the layout makes of it. 0 for a key no hardware sent.
        scan: i32,
        pressed: bool,
        repeat: bool,
        meta: i32,
    },
    Mouse(MouseStep),
    /// The window has the pointer capture, or lost it.
    PointerCapture(bool),
}

/// A controller's motion event. Cancelled, its `axes` are where the sticks last were, not where
/// they are, and are left out.
pub fn pad_input(device: i32, cancelled: bool, axes: [(i32, f32); PAD_AXES.len()]) -> RawInput {
    if cancelled {
        RawInput::PadCancel(device)
    } else {
        RawInput::PadMotion { device, axes }
    }
}

/// Takes raw input before GPUI. `true`: taken, and GPUI does not see it.
pub type Consumer = Box<dyn FnMut(RawInput) -> bool>;

thread_local! {
    static CONSUMER: RefCell<Option<Consumer>> = const { RefCell::new(None) };
}

/// What the activity's UI thread reported, for the main thread to offer.
static REPORTED: Mutex<VecDeque<RawInput>> = Mutex::new(VecDeque::new());

/// Offer raw input to `consumer` from now on, on this thread (GPUI's main thread). Without one,
/// controllers are left to Android, which makes arrow keys of them.
pub fn set_consumer(consumer: Option<Consumer>) {
    CONSUMER.with(|slot| *slot.borrow_mut() = consumer);
}

/// Whether the consumer took `input`. Not while it is already running.
pub fn offer(input: RawInput) -> bool {
    CONSUMER.with(|slot| {
        slot.try_borrow_mut()
            .ok()
            .and_then(|mut slot| slot.as_mut().map(|consumer| consumer(input)))
            .unwrap_or(false)
    })
}

fn reported() -> std::sync::MutexGuard<'static, VecDeque<RawInput>> {
    REPORTED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Keep what the UI thread reported until [`offer_reported`]. Of a device only its last word is
/// kept, so that nothing piles up without a consumer.
pub fn report(input: RawInput) {
    let device = |input: &RawInput| match input {
        RawInput::Device(device) => Some(device.id),
        RawInput::DeviceGone(id) => Some(*id),
        _ => None,
    };
    let mut queue = reported();
    let subject = device(&input);
    // A device that went and came back is told as both.
    let replaces = |known: &RawInput| match (&input, known) {
        (RawInput::Device(_), RawInput::DeviceGone(_)) => false,
        (RawInput::PointerCapture(_), RawInput::PointerCapture(_)) => true,
        _ => subject.is_some() && device(known) == subject,
    };
    queue.retain(|known| !replaces(known));
    queue.push_back(input);
}

/// Offer everything reported, oldest first, once there is a consumer.
pub fn offer_reported() {
    if !CONSUMER.with(|slot| slot.try_borrow().is_ok_and(|slot| slot.is_some())) {
        return;
    }
    loop {
        // The lock is not held while the consumer runs.
        let Some(input) = reported().pop_front() else {
            return;
        };
        offer(input);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::rc::Rc;

    #[test]
    fn a_motion_event_goes_by_its_source() {
        for (name, source, route) in [
            ("touchscreen", 0x1002, MotionRoute::Touch),
            ("stylus", 0x4002, MotionRoute::Touch),
            ("stylus on a touchscreen", 0x5002, MotionRoute::Touch),
            ("mouse", 0x2002, MotionRoute::Mouse),
            ("captured mouse", 0x2_0004, MotionRoute::MouseRelative),
            ("captured touchpad", 0x10_0008, MotionRoute::Touchpad),
            ("joystick", 0x100_0010, MotionRoute::Pad),
            ("joystick and gamepad", 0x100_0411, MotionRoute::Pad),
            ("trackball", 0x1_0004, MotionRoute::Unhandled),
            ("rotary encoder", 0x40_0000, MotionRoute::Unhandled),
            ("unknown", 0, MotionRoute::Unhandled),
        ] {
            assert_eq!(motion_route(source), route, "{name}");
        }
    }

    #[test]
    fn the_systems_keys_are_left_to_it() {
        for code in [
            3, 5, 6, 24, 25, 26, 27, 79, 84, 85, 91, 126, 164, 187, 221, 223, 224,
        ] {
            assert!(is_system_key(code), "{code}");
        }
        // Back, Menu, a letter, Enter, the arrows, a gamepad's A, Escape, F1.
        for code in [4, 82, 29, 66, 19, 22, 96, 110, 111, 131] {
            assert!(!is_system_key(code), "{code}");
        }
    }

    #[test]
    fn a_back_held_down_is_one_back() {
        assert_eq!(key_route(4, false), KeyRoute::App);
        assert_eq!(key_route(4, true), KeyRoute::Nobody);
        // An arrow and delete repeat, and volume goes on being Android's.
        assert_eq!(key_route(19, true), KeyRoute::App);
        assert_eq!(key_route(67, true), KeyRoute::App);
        assert_eq!(key_route(24, false), KeyRoute::System);
        assert_eq!(key_route(24, true), KeyRoute::System);
    }

    #[test]
    fn a_key_gpui_has_no_use_for_is_unhandled() {
        assert!(gpui_takes_key(66, true, 0));
        assert!(gpui_takes_key(77, false, 64), "it types");
        assert!(gpui_takes_key(59, false, 0), "Shift");
        assert!(
            !gpui_takes_key(96, false, 0),
            "a gamepad's A with no consumer"
        );
    }

    fn sample(action: MouseAction, x: f32, y: f32, buttons: u32) -> MouseSample {
        MouseSample {
            action,
            relative: false,
            x,
            y,
            buttons,
            scroll: (0.0, 0.0),
        }
    }

    fn button(button: u32, pressed: bool) -> MouseStep {
        MouseStep::Button { button, pressed }
    }

    /// Android's own order for a click: a hover, DOWN, BUTTON_PRESS, BUTTON_RELEASE, UP.
    #[test]
    fn a_click_is_one_press_and_one_release() {
        let mut mouse = Mouse::default();
        let moved = MouseStep::MovedTo { x: 5.0, y: 6.0 };
        assert_eq!(
            mouse.steps(sample(MouseAction::Motion, 5.0, 6.0, 0)),
            [moved]
        );
        assert_eq!(
            mouse.steps(sample(MouseAction::Motion, 5.0, 6.0, 1)),
            [button(1, true)]
        );
        assert_eq!(mouse.steps(sample(MouseAction::Button, 5.0, 6.0, 1)), []);
        assert_eq!(
            mouse.steps(sample(MouseAction::Button, 5.0, 6.0, 0)),
            [button(1, false)]
        );
        assert_eq!(mouse.steps(sample(MouseAction::Motion, 5.0, 6.0, 0)), []);
        assert_eq!(mouse.position(), (5.0, 6.0));
    }

    #[test]
    fn every_button_is_its_own_and_a_cancel_lets_all_go() {
        let mut mouse = Mouse::default();
        mouse.steps(sample(MouseAction::Motion, 0.0, 0.0, 0));
        assert_eq!(
            mouse.steps(sample(MouseAction::Button, 0.0, 0.0, 2 | 16)),
            [button(2, true), button(16, true)]
        );
        assert_eq!(mouse.buttons(), 2 | 16);
        // A stylus's button is no mouse's.
        assert_eq!(
            mouse.steps(sample(MouseAction::Button, 0.0, 0.0, 2 | 16 | 32)),
            []
        );
        assert_eq!(mouse.buttons(), 2 | 16);
        assert_eq!(
            mouse.steps(sample(MouseAction::Cancel, 0.0, 0.0, 2 | 16)),
            [button(2, false), button(16, false)]
        );
    }

    #[test]
    fn a_cancelled_motion_says_nothing_of_the_sticks() {
        let axes = PAD_AXES.map(|axis| (axis, 1.0));
        assert_eq!(pad_input(3, true, axes), RawInput::PadCancel(3));
        assert_eq!(
            pad_input(3, false, axes),
            RawInput::PadMotion { device: 3, axes }
        );
    }

    /// A touchpad's scroll and `input mouse tap`: DOWN, moves and UP with no button. The hover
    /// before and after is a mouse's.
    #[test]
    fn a_gesture_without_a_button_is_a_touch() {
        use GesturePhase::{End, Other, Start};
        let mut mouse = Mouse::default();
        let gesture = |mouse: &mut Mouse, buttons| {
            [Other, Start, Other, End, Other].map(|phase| mouse.touches(phase, buttons))
        };
        assert_eq!(gesture(&mut mouse, 0), [false, true, true, true, false]);
        assert_eq!(gesture(&mut mouse, 1), [false; 5]);
        // A button that goes down in the middle does not make it another gesture.
        assert!(mouse.touches(Start, 0));
        assert!(mouse.touches(Other, 1));
        // One that never ended leaves nothing behind.
        assert!(!mouse.touches(Start, 2));
        assert!(!mouse.touches(Other, 2));
    }

    /// A captured mouse's button event repeats the delta of the move beside it.
    #[test]
    fn a_captured_mouse_moves_once_for_each_move() {
        let mut mouse = Mouse::default();
        let captured = |action, buttons| MouseSample {
            relative: true,
            ..sample(action, 3.0, -2.0, buttons)
        };
        let moved = MouseStep::MovedBy { dx: 3.0, dy: -2.0 };
        assert_eq!(
            mouse.steps(captured(MouseAction::Motion, 1)),
            [moved, button(1, true)]
        );
        assert_eq!(mouse.steps(captured(MouseAction::Button, 1)), []);
        assert_eq!(mouse.steps(captured(MouseAction::Motion, 1)), [moved]);
        assert_eq!(mouse.position(), (0.0, 0.0), "a delta is no place");
    }

    #[test]
    fn the_wheel_turns_only_on_its_own_event() {
        let mut mouse = Mouse::default();
        mouse.steps(sample(MouseAction::Motion, 0.0, 0.0, 0));
        let wheel = |action| MouseSample {
            scroll: (0.0, 1.0),
            ..sample(action, 0.0, 0.0, 0)
        };
        assert_eq!(
            mouse.steps(wheel(MouseAction::Scroll)),
            [MouseStep::Scrolled {
                right: 0.0,
                up: 1.0
            }]
        );
        assert_eq!(mouse.steps(wheel(MouseAction::Motion)), []);
    }

    fn device(id: i32, descriptor: &str) -> RawInput {
        RawInput::Device(InputDevice {
            id,
            descriptor: descriptor.to_owned(),
            sources: 0,
            keyboard_type: 0,
            face_buttons: false,
            axes: Vec::new(),
        })
    }

    /// One test for the consumer and the queue: the queue is the process's.
    #[test]
    fn what_was_reported_waits_for_the_consumer() {
        assert!(!offer(RawInput::DeviceGone(1)), "nobody to take it");
        report(device(1, "old"));
        report(device(1, "new"));
        report(device(2, "other"));
        report(RawInput::DeviceGone(2));
        report(device(2, "back"));
        report(RawInput::PointerCapture(true));
        report(RawInput::PointerCapture(false));
        offer_reported();

        let taken = Rc::new(RefCell::new(Vec::new()));
        let log = Rc::clone(&taken);
        set_consumer(Some(Box::new(move |input| {
            // One that offers more from within is not run again inside itself.
            assert!(!offer(RawInput::DeviceGone(9)));
            log.borrow_mut().push(input);
            true
        })));
        offer_reported();
        assert_eq!(
            taken.take(),
            [
                device(1, "new"),
                RawInput::DeviceGone(2),
                device(2, "back"),
                RawInput::PointerCapture(false),
            ]
        );
        offer_reported();
        assert!(taken.borrow().is_empty());
        assert!(offer(RawInput::DeviceGone(1)));
        set_consumer(None);
        assert!(!offer(RawInput::DeviceGone(1)));
    }
}
