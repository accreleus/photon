//! Controllers on Android, from what the activity reads of them (key codes, axis values and motion
//! ranges, all plain numbers) to core's [`GamepadSnapshot`]s. Nothing here is Android's, so it is
//! tested on any host, as `android_rules` is.
//!
//! Android has no "gamepad state" to poll: a controller is an `InputDevice` that sends key events
//! and joystick motion events, so the state is kept here, per device, and [`Gamepads::poll`] reads
//! it. Only the newest value of an axis counts (the batched samples of a motion event are older
//! ones). Mapping to the wire, the numbers (amendment 80), the send rate and the wait for rest are
//! core's (`input_capture.rs`, "Gamepads").
//!
//! - **Which devices** ([`DeviceDescription::is_pad`]): an A button, and either sticks or a gamepad
//!   source on something that is not a full keyboard. Android gives keyboards and remotes a gamepad
//!   source freely, and one taken for a controller would hide the on-screen pad.
//! - **Ids** ([`Pads::describe`]): from `InputDevice.getDescriptor()`, which stays the same when a
//!   controller leaves and comes back; the device id does not. Two controllers with one descriptor
//!   are told apart by the order they came in.
//! - **Buttons**: `KEYCODE_BUTTON_*` by position, as the W3C layout names them. The d-pad is a hat
//!   (`AXIS_HAT_X`/`_Y`) or the `KEYCODE_DPAD_*` keys, whichever the controller sends. Some
//!   controllers send Back and Menu for View and Menu.
//! - **Triggers**: `AXIS_LTRIGGER`/`_RTRIGGER` or `AXIS_BRAKE`/`_GAS`; without any of them the
//!   digital `BUTTON_L2`/`_R2`.
//! - **Sticks**: `AXIS_X`/`_Y` and `AXIS_Z`/`_RZ`. A controller Android has no layout for may have
//!   its right stick on `AXIS_RX`/`_RY` and its triggers on `AXIS_Z`/`_RZ`. A value within the
//!   range's `flat` is rest, as Android's own guide has it. Android's y is down-positive, core's up.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};

use quasar_client_core::input::{GamepadButton, GamepadSnapshot};

/// `android.view.InputDevice.SOURCE_*`.
const SOURCE_GAMEPAD: u32 = 0x0000_0401;
const SOURCE_JOYSTICK: u32 = 0x0100_0010;

/// `InputDevice.KEYBOARD_TYPE_ALPHABETIC`.
const KEYBOARD_ALPHABETIC: i32 = 2;

/// `android.view.MotionEvent.AXIS_*`.
pub mod axis {
    pub const X: i32 = 0;
    pub const Y: i32 = 1;
    pub const Z: i32 = 11;
    pub const RX: i32 = 12;
    pub const RY: i32 = 13;
    pub const RZ: i32 = 14;
    pub const HAT_X: i32 = 15;
    pub const HAT_Y: i32 = 16;
    pub const LTRIGGER: i32 = 17;
    pub const RTRIGGER: i32 = 18;
    pub const GAS: i32 = 22;
    pub const BRAKE: i32 = 23;
}

/// `android.view.KeyEvent.KEYCODE_*`, the ones a controller sends.
pub mod key {
    pub const BACK: i32 = 4;
    pub const DPAD_UP: i32 = 19;
    pub const DPAD_DOWN: i32 = 20;
    pub const DPAD_LEFT: i32 = 21;
    pub const DPAD_RIGHT: i32 = 22;
    pub const MENU: i32 = 82;
    pub const BUTTON_A: i32 = 96;
    pub const BUTTON_B: i32 = 97;
    pub const BUTTON_X: i32 = 99;
    pub const BUTTON_Y: i32 = 100;
    pub const BUTTON_L1: i32 = 102;
    pub const BUTTON_R1: i32 = 103;
    pub const BUTTON_L2: i32 = 104;
    pub const BUTTON_R2: i32 = 105;
    pub const BUTTON_THUMBL: i32 = 106;
    pub const BUTTON_THUMBR: i32 = 107;
    pub const BUTTON_START: i32 = 108;
    pub const BUTTON_SELECT: i32 = 109;
    pub const BUTTON_MODE: i32 = 110;
}

/// Each W3C button that is a key, and the key codes that press it. The triggers are not here
/// ([`Pad::trigger`]).
const BUTTONS: [(GamepadButton, &[i32]); 15] = [
    (GamepadButton::South, &[key::BUTTON_A]),
    (GamepadButton::East, &[key::BUTTON_B]),
    (GamepadButton::West, &[key::BUTTON_X]),
    (GamepadButton::North, &[key::BUTTON_Y]),
    (GamepadButton::LeftShoulder, &[key::BUTTON_L1]),
    (GamepadButton::RightShoulder, &[key::BUTTON_R1]),
    (GamepadButton::Back, &[key::BUTTON_SELECT, key::BACK]),
    (GamepadButton::Start, &[key::BUTTON_START, key::MENU]),
    (GamepadButton::LeftStick, &[key::BUTTON_THUMBL]),
    (GamepadButton::RightStick, &[key::BUTTON_THUMBR]),
    (GamepadButton::DpadUp, &[key::DPAD_UP]),
    (GamepadButton::DpadDown, &[key::DPAD_DOWN]),
    (GamepadButton::DpadLeft, &[key::DPAD_LEFT]),
    (GamepadButton::DpadRight, &[key::DPAD_RIGHT]),
    (GamepadButton::Guide, &[key::BUTTON_MODE]),
];

/// Whether `code` is one only a controller sends (`KeyEvent.isGamepadButton`): `BUTTON_A` to
/// `BUTTON_MODE`, and the numbered buttons 1 to 16.
fn is_gamepad_button(code: i32) -> bool {
    (key::BUTTON_A..=key::BUTTON_MODE).contains(&code) || (188..=203).contains(&code)
}

/// One axis's `InputDevice.MotionRange`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AxisRange {
    pub axis: i32,
    pub min: f32,
    pub max: f32,
    /// How far from the centre still counts as rest.
    pub flat: f32,
}

/// An `InputDevice`, as the activity read it when it appeared or changed.
#[derive(Debug, Clone, PartialEq)]
pub struct DeviceDescription {
    /// `getId()`: this connection's.
    pub device: i32,
    /// `getDescriptor()`: the hardware's, the same when it comes back.
    pub descriptor: String,
    /// `getSources()`.
    pub sources: u32,
    /// `getKeyboardType()`.
    pub keyboard_type: i32,
    /// `hasKeys(KEYCODE_BUTTON_A)`.
    pub face_buttons: bool,
    /// Its joystick axes.
    pub axes: Vec<AxisRange>,
}

impl DeviceDescription {
    /// Whether this is a controller to play with (module docs, "Which devices").
    pub fn is_pad(&self) -> bool {
        let has = |axis: i32| self.axes.iter().any(|range| range.axis == axis);
        let from = |source: u32| self.sources & source == source;
        let sticks = from(SOURCE_JOYSTICK) && has(axis::X) && has(axis::Y);
        self.face_buttons
            && (sticks || (from(SOURCE_GAMEPAD) && self.keyboard_type != KEYBOARD_ALPHABETIC))
    }
}

/// What a controller holds now.
#[derive(Debug, Default)]
struct Held {
    keys: BTreeSet<i32>,
    axes: BTreeMap<i32, f32>,
}

/// One connected controller.
#[derive(Debug)]
struct Pad {
    id: u64,
    descriptor: String,
    /// Which of the controllers with this descriptor it is.
    ordinal: u32,
    ranges: Vec<AxisRange>,
    held: Held,
}

impl Pad {
    fn range(&self, axis: i32) -> Option<&AxisRange> {
        self.ranges.iter().find(|range| range.axis == axis)
    }

    fn has(&self, axis: i32) -> bool {
        self.range(axis).is_some()
    }

    /// Whether the right stick is on RX/RY and the triggers on Z/RZ: a controller with both pairs
    /// and no trigger axis of its own.
    fn triggers_on_z(&self) -> bool {
        [axis::Z, axis::RZ, axis::RX, axis::RY]
            .into_iter()
            .all(|axis| self.has(axis))
            && ![axis::LTRIGGER, axis::RTRIGGER, axis::BRAKE, axis::GAS]
                .into_iter()
                .any(|axis| self.has(axis))
    }

    /// A stick axis, `-1.0..=1.0`, zero within the range's `flat`.
    fn stick(&self, axis: i32) -> f64 {
        let (Some(value), Some(range)) = (self.held.axes.get(&axis), self.range(axis)) else {
            return 0.0;
        };
        let middle = (range.min + range.max) / 2.0;
        let reach = (range.max - range.min) / 2.0;
        let from_middle = value - middle;
        if !from_middle.is_finite() || reach <= 0.0 || from_middle.abs() <= range.flat {
            return 0.0;
        }
        f64::from(from_middle / reach).clamp(-1.0, 1.0)
    }

    /// A trigger, `0.0..=1.0`: the most pulled of `axes` that the controller has, or its digital
    /// button when it has none of them.
    fn trigger(&self, axes: &[i32], button: i32) -> f64 {
        let mut analog = axes.iter().filter_map(|axis| self.range(*axis)).peekable();
        if analog.peek().is_none() {
            return f64::from(u8::from(self.held.keys.contains(&button)));
        }
        analog
            .map(|range| {
                let Some(value) = self.held.axes.get(&range.axis) else {
                    return 0.0;
                };
                let pulled = value - range.min;
                let reach = range.max - range.min;
                if !pulled.is_finite() || reach <= 0.0 || pulled <= range.flat {
                    return 0.0;
                }
                f64::from(pulled / reach).clamp(0.0, 1.0)
            })
            .fold(0.0, f64::max)
    }

    fn snapshot(&self) -> GamepadSnapshot {
        let mut snapshot = GamepadSnapshot::new(self.id);
        for (button, codes) in BUTTONS {
            if codes.iter().any(|code| self.held.keys.contains(code)) {
                snapshot.set(button, 1.0);
            }
        }
        let hat = |axis: i32| self.held.axes.get(&axis).copied().unwrap_or(0.0);
        for (button, on) in [
            (GamepadButton::DpadUp, hat(axis::HAT_Y) < -0.5),
            (GamepadButton::DpadDown, hat(axis::HAT_Y) > 0.5),
            (GamepadButton::DpadLeft, hat(axis::HAT_X) < -0.5),
            (GamepadButton::DpadRight, hat(axis::HAT_X) > 0.5),
        ] {
            if on {
                snapshot.set(button, 1.0);
            }
        }
        let (left, right): (&[i32], &[i32]) = if self.triggers_on_z() {
            (&[axis::Z], &[axis::RZ])
        } else {
            (&[axis::LTRIGGER, axis::BRAKE], &[axis::RTRIGGER, axis::GAS])
        };
        snapshot.set(
            GamepadButton::LeftTrigger,
            self.trigger(left, key::BUTTON_L2),
        );
        snapshot.set(
            GamepadButton::RightTrigger,
            self.trigger(right, key::BUTTON_R2),
        );
        let on_z = self.has(axis::Z) && self.has(axis::RZ) && !self.triggers_on_z();
        let (right_x, right_y) = if on_z {
            (axis::Z, axis::RZ)
        } else {
            (axis::RX, axis::RY)
        };
        // Subtracted, not negated: a stick at rest is 0.0, never -0.0.
        snapshot.left_x = self.stick(axis::X);
        snapshot.left_y = 0.0 - self.stick(axis::Y);
        snapshot.right_x = self.stick(right_x);
        snapshot.right_y = 0.0 - self.stick(right_y);
        snapshot
    }
}

/// The snapshot id of the `ordinal`th controller with `descriptor`: FNV-1a, written out because an
/// id has to stay the same for as long as the app runs. The top bit is always set, so it is never
/// the on-screen pad's id (`model::touch::TOUCH_PAD_ID`).
fn pad_id(descriptor: &str, ordinal: u32) -> u64 {
    let hash = descriptor
        .bytes()
        .chain(ordinal.to_le_bytes())
        .fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
            (hash ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3)
        });
    hash | (1 << 63)
}

/// Every controller connected, by Android's device id.
#[derive(Debug, Default)]
pub struct Pads {
    connected: BTreeMap<i32, Pad>,
    /// What devices nobody has described yet hold: a controller's first press can arrive before
    /// its description, which comes over another thread.
    undescribed: BTreeMap<i32, Held>,
    /// The devices described as something else: a keyboard, a remote, a touch screen.
    others: BTreeSet<i32>,
}

/// The most devices whose input is kept before they are described.
const UNDESCRIBED_MAX: usize = 8;

impl Pads {
    /// A device appeared or changed. Whether the list of controllers did.
    pub fn describe(&mut self, device: DeviceDescription) -> bool {
        if !device.is_pad() {
            let was_pad = self.remove(device.device);
            self.others.insert(device.device);
            return was_pad;
        }
        self.others.remove(&device.device);
        if let Some(pad) = self.connected.get_mut(&device.device) {
            if pad.descriptor == device.descriptor {
                pad.ranges = device.axes;
                return false;
            }
        }
        // Gone and back under one device id, as another controller.
        self.connected.remove(&device.device);
        let ordinal = (0..)
            .find(|ordinal| {
                !self
                    .connected
                    .values()
                    .any(|pad| pad.descriptor == device.descriptor && pad.ordinal == *ordinal)
            })
            .unwrap_or_default();
        let held = self.undescribed.remove(&device.device).unwrap_or_default();
        self.connected.insert(
            device.device,
            Pad {
                id: pad_id(&device.descriptor, ordinal),
                descriptor: device.descriptor,
                ordinal,
                ranges: device.axes,
                held,
            },
        );
        true
    }

    /// A device is gone, with whatever it held. Whether it was a controller.
    pub fn remove(&mut self, device: i32) -> bool {
        self.undescribed.remove(&device);
        self.others.remove(&device);
        self.connected.remove(&device).is_some()
    }

    /// What `device` holds, for an event of its own.
    fn held(&mut self, device: i32) -> Option<&mut Held> {
        if let Some(pad) = self.connected.get_mut(&device) {
            return Some(&mut pad.held);
        }
        if self.undescribed.len() >= UNDESCRIBED_MAX && !self.undescribed.contains_key(&device) {
            return None;
        }
        Some(self.undescribed.entry(device).or_default())
    }

    /// A key of `device` went down or up. Whether it is a controller's: any `BUTTON_*`, and from a
    /// connected controller the d-pad's keys, Back and Menu. Nothing of a device known to be
    /// something else is: a remote with a gamepad's buttons keeps what Android makes of them.
    pub fn key(&mut self, device: i32, code: i32, pressed: bool) -> bool {
        if self.others.contains(&device) {
            return false;
        }
        let known = BUTTONS.iter().any(|(_, codes)| codes.contains(&code));
        let pads = is_gamepad_button(code) || (known && self.connected.contains_key(&device));
        if !pads {
            return false;
        }
        if let Some(held) = self.held(device) {
            if pressed {
                held.keys.insert(code);
            } else {
                held.keys.remove(&code);
            }
        }
        true
    }

    /// A joystick motion event of `device`: the newest value of each axis. Whether it may be a
    /// controller's.
    pub fn motion(&mut self, device: i32, axes: &[(i32, f32)]) -> bool {
        if self.others.contains(&device) {
            return false;
        }
        if let Some(held) = self.held(device) {
            held.axes.extend(axes.iter().copied());
        }
        true
    }

    /// Android took `device`'s motion away: its sticks, triggers and hat are at rest until it moves
    /// again. Its buttons come up by events of their own. Whether it may be a controller's.
    pub fn cancel(&mut self, device: i32) -> bool {
        if self.others.contains(&device) {
            return false;
        }
        if let Some(pad) = self.connected.get_mut(&device) {
            pad.held.axes.clear();
        }
        if let Some(held) = self.undescribed.get_mut(&device) {
            held.axes.clear();
        }
        true
    }

    /// Everything let go: the window lost the input focus, and what the controllers do from here is
    /// another window's to hear.
    pub fn rest(&mut self) {
        self.undescribed.clear();
        for pad in self.connected.values_mut() {
            pad.held = Held::default();
        }
    }

    pub fn len(&self) -> usize {
        self.connected.len()
    }

    /// Every connected controller now, in the order of Android's device ids.
    pub fn snapshots(&self) -> Vec<GamepadSnapshot> {
        self.connected.values().map(Pad::snapshot).collect()
    }
}

thread_local! {
    /// The process's controllers, fed and read on GPUI's main thread.
    static PADS: RefCell<Pads> = RefCell::default();
}

/// Run `f` on the process's controllers.
pub(super) fn with_pads<R>(f: impl FnOnce(&mut Pads) -> R) -> R {
    PADS.with(|pads| f(&mut pads.borrow_mut()))
}

/// Reads the connected controllers.
#[derive(Debug, Default)]
pub struct Gamepads;

impl Gamepads {
    /// Every connected controller, as its events have left it.
    pub fn poll(&mut self) -> Vec<GamepadSnapshot> {
        with_pads(|pads| pads.snapshots())
    }
}

/// How many controllers are connected now.
pub fn connected_gamepads() -> usize {
    with_pads(|pads| pads.len())
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    pub fn range(axis: i32, min: f32, max: f32, flat: f32) -> AxisRange {
        AxisRange {
            axis,
            min,
            max,
            flat,
        }
    }

    /// A controller with Android's standard axes, its triggers on LTRIGGER and RTRIGGER.
    pub fn standard(device: i32, descriptor: &str) -> DeviceDescription {
        let mut axes: Vec<AxisRange> = [axis::X, axis::Y, axis::Z, axis::RZ]
            .map(|axis| range(axis, -1.0, 1.0, 0.1))
            .to_vec();
        axes.extend([axis::HAT_X, axis::HAT_Y].map(|axis| range(axis, -1.0, 1.0, 0.0)));
        axes.extend([axis::LTRIGGER, axis::RTRIGGER].map(|axis| range(axis, 0.0, 1.0, 0.0)));
        DeviceDescription {
            device,
            descriptor: descriptor.to_owned(),
            sources: SOURCE_GAMEPAD | SOURCE_JOYSTICK,
            keyboard_type: 1,
            face_buttons: true,
            axes,
        }
    }

    fn with_axes(axes: Vec<AxisRange>) -> Pads {
        let mut pads = Pads::default();
        assert!(pads.describe(DeviceDescription {
            axes,
            ..standard(1, "pad")
        }));
        pads
    }

    fn one(pads: &Pads) -> GamepadSnapshot {
        let read = pads.snapshots();
        assert_eq!(read.len(), 1);
        read[0]
    }

    fn pressed(snapshot: &GamepadSnapshot) -> Vec<usize> {
        (0..snapshot.buttons.len())
            .filter(|index| snapshot.buttons[*index] > 0.0)
            .collect()
    }

    /// Every key code, against the W3C index it must light, and nothing else.
    #[test]
    fn every_button_key_lights_its_own_w3c_button() {
        let table = [
            (96, 0),
            (97, 1),
            (99, 2),
            (100, 3),
            (102, 4),
            (103, 5),
            (109, 8),
            (4, 8),
            (108, 9),
            (82, 9),
            (106, 10),
            (107, 11),
            (19, 12),
            (20, 13),
            (21, 14),
            (22, 15),
            (110, 16),
        ];
        let mut pads = Pads::default();
        pads.describe(standard(1, "pad"));
        for (code, index) in table {
            assert!(pads.key(1, code, true), "{code}");
            assert_eq!(pressed(&one(&pads)), [index], "{code}");
            assert!(pads.key(1, code, false), "{code}");
            assert_eq!(pressed(&one(&pads)), Vec::<usize>::new(), "{code}");
        }
        let covered: BTreeSet<usize> = table.iter().map(|(_, index)| *index).collect();
        let all_but_triggers: BTreeSet<usize> = (0..17).filter(|i| *i != 6 && *i != 7).collect();
        assert_eq!(covered, all_but_triggers);
    }

    #[test]
    fn triggers_are_analog_on_either_pair_of_axes() {
        for (left, right) in [(axis::LTRIGGER, axis::RTRIGGER), (axis::BRAKE, axis::GAS)] {
            let mut pads = with_axes(vec![
                range(left, 0.0, 1.0, 0.0),
                range(right, 0.0, 1.0, 0.0),
            ]);
            // The digital key comes with the first pull; the axis says how far.
            pads.key(1, key::BUTTON_L2, true);
            pads.motion(1, &[(left, 0.25), (right, 1.0)]);
            let read = one(&pads);
            assert_eq!(read.buttons[6], 0.25);
            assert_eq!(read.buttons[7], 1.0);
        }
    }

    /// A controller that reports a trigger on both conventions' axes: the pulled one counts.
    #[test]
    fn a_trigger_on_both_axes_is_the_one_that_moves() {
        let mut pads = with_axes(
            [axis::LTRIGGER, axis::BRAKE, axis::RTRIGGER, axis::GAS]
                .map(|axis| range(axis, 0.0, 1.0, 0.0))
                .to_vec(),
        );
        pads.motion(1, &[(axis::LTRIGGER, 0.0), (axis::BRAKE, 0.5)]);
        pads.motion(1, &[(axis::RTRIGGER, 0.75), (axis::GAS, 0.0)]);
        let read = one(&pads);
        assert_eq!((read.buttons[6], read.buttons[7]), (0.5, 0.75));
    }

    #[test]
    fn triggers_without_an_axis_are_their_buttons() {
        let mut pads = with_axes(vec![range(axis::X, -1.0, 1.0, 0.0)]);
        pads.key(1, key::BUTTON_L2, true);
        assert_eq!(one(&pads).buttons[6], 1.0);
        pads.key(1, key::BUTTON_L2, false);
        pads.key(1, key::BUTTON_R2, true);
        assert_eq!(pressed(&one(&pads)), [7]);
    }

    /// No layout of Android's: the right stick on RX/RY, the triggers on Z/RZ over `-1..=1`,
    /// which rest at -1.
    #[test]
    fn an_unknown_controllers_triggers_on_z_are_not_its_right_stick() {
        let mut pads = with_axes(
            [axis::X, axis::Y, axis::Z, axis::RZ, axis::RX, axis::RY]
                .map(|axis| range(axis, -1.0, 1.0, 0.0))
                .to_vec(),
        );
        // Not moved yet: at rest, though the middle of the range is half pulled.
        assert_eq!(pressed(&one(&pads)), Vec::<usize>::new());
        pads.motion(
            1,
            &[
                (axis::Z, 0.0),
                (axis::RZ, -1.0),
                (axis::RX, 0.5),
                (axis::RY, 1.0),
            ],
        );
        let read = one(&pads);
        assert_eq!((read.buttons[6], read.buttons[7]), (0.5, 0.0));
        assert_eq!((read.right_x, read.right_y), (0.5, -1.0));
    }

    #[test]
    fn the_hat_and_the_d_pad_keys_are_one_d_pad() {
        let mut pads = Pads::default();
        pads.describe(standard(1, "pad"));
        for (axes, lit) in [
            ([(axis::HAT_X, 0.0), (axis::HAT_Y, -1.0)], vec![12]),
            ([(axis::HAT_X, 0.0), (axis::HAT_Y, 1.0)], vec![13]),
            ([(axis::HAT_X, -1.0), (axis::HAT_Y, 0.0)], vec![14]),
            ([(axis::HAT_X, 1.0), (axis::HAT_Y, 0.0)], vec![15]),
            ([(axis::HAT_X, 1.0), (axis::HAT_Y, -1.0)], vec![12, 15]),
            ([(axis::HAT_X, 0.0), (axis::HAT_Y, 0.0)], vec![]),
        ] {
            pads.motion(1, &axes);
            assert_eq!(pressed(&one(&pads)), lit, "{axes:?}");
        }
        pads.key(1, key::DPAD_LEFT, true);
        pads.motion(1, &[(axis::HAT_Y, 1.0)]);
        assert_eq!(pressed(&one(&pads)), [13, 14]);
    }

    /// Android's y grows downwards; core's snapshot grows upwards.
    #[test]
    fn a_stick_pushed_up_is_positive() {
        let mut pads = Pads::default();
        pads.describe(standard(1, "pad"));
        pads.motion(
            1,
            &[
                (axis::X, 0.5),
                (axis::Y, -1.0),
                (axis::Z, -0.5),
                (axis::RZ, 1.0),
            ],
        );
        let read = one(&pads);
        assert_eq!((read.left_x, read.left_y), (0.5, 1.0));
        assert_eq!((read.right_x, read.right_y), (-0.5, -1.0));
        // Pushed up is negative on the wire, W3C's down-positive.
        assert_eq!(read.wire_state().1[1], -1.0);
    }

    #[test]
    fn a_stick_within_its_flat_is_at_rest() {
        let mut pads = Pads::default();
        pads.describe(standard(1, "pad"));
        pads.motion(1, &[(axis::X, 0.1), (axis::Y, -0.09)]);
        let read = one(&pads);
        assert_eq!((read.left_x, read.left_y), (0.0, 0.0));
        assert!(read.left_y.is_sign_positive(), "not -0.0");
        // Past it the value is the axis's own, not measured from the edge of the flat.
        pads.motion(1, &[(axis::X, 0.25)]);
        assert_eq!(one(&pads).left_x, 0.25);
    }

    #[test]
    fn a_range_that_is_not_one_is_scaled_and_a_bad_value_is_rest() {
        let mut pads = with_axes(vec![
            range(axis::X, 0.0, 255.0, 0.0),
            range(axis::Y, 0.0, 0.0, 0.0),
        ]);
        pads.motion(1, &[(axis::X, 255.0), (axis::Y, 3.0)]);
        let read = one(&pads);
        assert_eq!((read.left_x, read.left_y), (1.0, 0.0));
        pads.motion(1, &[(axis::X, 191.25)]);
        assert_eq!(one(&pads).left_x, 0.5);
        pads.motion(1, &[(axis::X, f32::NAN)]);
        assert_eq!(one(&pads).left_x, 0.0);
    }

    #[test]
    fn two_controllers_keep_their_state_apart() {
        let mut pads = Pads::default();
        pads.describe(standard(3, "first"));
        pads.describe(standard(5, "second"));
        pads.key(5, key::BUTTON_A, true);
        pads.motion(3, &[(axis::X, 1.0)]);
        let read = pads.snapshots();
        assert_eq!(read.len(), 2);
        assert_ne!(read[0].id, read[1].id);
        assert_eq!((read[0].left_x, read[1].left_x), (1.0, 0.0));
        assert_eq!(pressed(&read[0]), Vec::<usize>::new());
        assert_eq!(pressed(&read[1]), [0]);
    }

    /// Unplugged with A held, back under a new device id: the same controller, holding nothing.
    #[test]
    fn a_controller_that_comes_back_is_the_same_one_at_rest() {
        let mut pads = Pads::default();
        pads.describe(standard(3, "pad"));
        let id = one(&pads).id;
        pads.key(3, key::BUTTON_A, true);
        pads.motion(3, &[(axis::X, 1.0)]);
        assert!(pads.remove(3));
        assert!(pads.snapshots().is_empty());
        assert!(!pads.remove(3), "already gone");
        pads.describe(standard(9, "pad"));
        let read = one(&pads);
        assert_eq!(read.id, id);
        assert_eq!(pressed(&read), Vec::<usize>::new());
        assert_eq!(read.left_x, 0.0);
    }

    #[test]
    fn controllers_with_one_descriptor_are_told_apart() {
        let mut pads = Pads::default();
        pads.describe(standard(3, "pad"));
        pads.describe(standard(4, "pad"));
        let ids: Vec<u64> = pads.snapshots().iter().map(|pad| pad.id).collect();
        assert_ne!(ids[0], ids[1]);
        // The first leaves and comes back: it takes its own place again, not the second's.
        pads.remove(3);
        pads.describe(standard(8, "pad"));
        let after: Vec<u64> = pads.snapshots().iter().map(|pad| pad.id).collect();
        assert_eq!(after, [ids[1], ids[0]]);
    }

    /// The value itself, so that no change of the hash goes unseen, and never the on-screen pad's.
    #[test]
    fn an_id_is_the_descriptors_alone() {
        assert_eq!(pad_id("pad", 0), pad_id("pad", 0));
        assert_ne!(pad_id("pad", 0), pad_id("pad", 1));
        assert_ne!(pad_id("pad", 0), pad_id("pae", 0));
        for descriptor in ["", "pad", "0123456789abcdef"] {
            assert_ne!(pad_id(descriptor, 0) >> 63, 0);
        }
        assert_eq!(crate::model::touch::TOUCH_PAD_ID >> 63, 0);
    }

    /// Described again (its settings changed): the same controller, still holding what it held.
    #[test]
    fn a_controller_described_again_keeps_what_it_holds() {
        let mut pads = Pads::default();
        assert!(pads.describe(standard(1, "pad")));
        pads.key(1, key::BUTTON_B, true);
        let before = one(&pads);
        let mut again = standard(1, "pad");
        again.axes.retain(|range| range.axis != axis::Z);
        assert!(!pads.describe(again), "the list did not change");
        assert_eq!(one(&pads), before);
        // Another controller under the same device id is another controller.
        assert!(pads.describe(standard(1, "other")));
        assert_ne!(one(&pads).id, before.id);
        assert_eq!(pressed(&one(&pads)), Vec::<usize>::new());
    }

    #[test]
    fn a_press_before_the_description_is_not_lost() {
        let mut pads = Pads::default();
        assert!(pads.key(7, key::BUTTON_A, true));
        pads.motion(7, &[(axis::X, 1.0)]);
        assert!(pads.snapshots().is_empty(), "not a controller yet");
        pads.describe(standard(7, "pad"));
        assert_eq!(pressed(&one(&pads)), [0]);
        assert_eq!(one(&pads).left_x, 1.0);
        for device in 20..40 {
            pads.key(device, key::BUTTON_A, true);
        }
        assert_eq!(pads.undescribed.len(), UNDESCRIBED_MAX);
    }

    /// Back, Menu and the arrows are a keyboard's or the system's unless a controller sent them.
    #[test]
    fn only_a_controllers_own_keys_are_taken() {
        let mut pads = Pads::default();
        pads.describe(standard(1, "pad"));
        for code in [key::BACK, key::MENU, key::DPAD_UP, key::DPAD_LEFT] {
            assert!(!pads.key(2, code, true), "{code} from a keyboard");
            assert!(pads.key(1, code, true), "{code} from the controller");
        }
        // Volume, power, a letter, d-pad centre: never a controller's.
        for code in [24, 25, 26, 29, 23, 62] {
            assert!(!pads.key(1, code, true), "{code}");
        }
        // Every gamepad code is a controller's, whoever sends it and whether it is mapped or not.
        for code in (96..=110).chain(188..=203) {
            assert!(pads.key(2, code, true), "{code}");
        }
        for code in [95, 111, 187, 204] {
            assert!(!pads.key(1, code, true), "{code}");
        }
    }

    #[test]
    fn keyboards_and_remotes_are_no_controllers() {
        let pad = standard(1, "pad");
        assert!(pad.is_pad());
        let keyboard = DeviceDescription {
            sources: 0x101 | SOURCE_GAMEPAD,
            keyboard_type: KEYBOARD_ALPHABETIC,
            axes: Vec::new(),
            ..pad.clone()
        };
        assert!(!keyboard.is_pad(), "a keyboard with a gamepad source");
        assert!(
            DeviceDescription {
                keyboard_type: 1,
                ..keyboard.clone()
            }
            .is_pad(),
            "buttons and a d-pad, no sticks"
        );
        assert!(
            DeviceDescription {
                keyboard_type: KEYBOARD_ALPHABETIC,
                ..pad.clone()
            }
            .is_pad(),
            "a controller with a chat pad"
        );
        assert!(
            !DeviceDescription {
                face_buttons: false,
                ..pad.clone()
            }
            .is_pad(),
            "motion sensors with a joystick source"
        );
        let mut pads = Pads::default();
        assert!(!pads.describe(keyboard.clone()));
        assert_eq!(pads.len(), 0);
        // Described as a controller, then as something else.
        assert!(pads.describe(pad));
        assert!(pads.describe(keyboard));
        assert_eq!(pads.len(), 0);
    }

    /// A remote that has an A and a joystick source, and no sticks: described, none of it is a
    /// controller's, and its keys are left for the screens and for Android.
    #[test]
    fn a_remotes_keys_are_left_alone() {
        let remote = DeviceDescription {
            sources: 0x301 | SOURCE_JOYSTICK,
            axes: Vec::new(),
            ..standard(4, "remote")
        };
        let mut pads = Pads::default();
        assert!(pads.key(4, key::BUTTON_A, true), "not described yet");
        assert!(!pads.describe(remote.clone()));
        for code in [key::BUTTON_A, key::DPAD_UP, key::BACK, key::MENU] {
            assert!(!pads.key(4, code, true), "{code}");
        }
        assert!(!pads.motion(4, &[(axis::X, 1.0)]));
        assert!(!pads.cancel(4));
        assert!(pads.undescribed.is_empty());
        assert_eq!(pads.len(), 0);
        // The id goes to a controller later.
        pads.remove(4);
        assert!(pads.key(4, key::BUTTON_A, true));
        pads.describe(remote);
        pads.describe(standard(4, "pad"));
        assert!(pads.key(4, key::BUTTON_B, true));
        assert_eq!(pressed(&one(&pads)), [1]);
    }

    /// The cancel that comes with a lost focus carries the last position, and may come after
    /// everything was let go.
    #[test]
    fn a_cancelled_motion_is_rest() {
        let mut pads = Pads::default();
        pads.describe(standard(1, "pad"));
        pads.describe(standard(2, "other"));
        pads.key(1, key::BUTTON_A, true);
        for device in [1, 2] {
            assert!(pads.motion(
                device,
                &[(axis::X, 1.0), (axis::LTRIGGER, 1.0), (axis::HAT_X, 1.0)]
            ));
        }
        assert!(pads.cancel(1));
        let read = pads.snapshots();
        assert_eq!((read[0].left_x, pressed(&read[0])), (0.0, vec![0]));
        assert_eq!((read[1].left_x, pressed(&read[1])), (1.0, vec![6, 15]));
        // Before its description too.
        pads.motion(7, &[(axis::X, 1.0)]);
        pads.cancel(7);
        pads.describe(standard(7, "late"));
        assert_eq!(pads.snapshots()[2].left_x, 0.0);
    }

    #[test]
    fn losing_the_focus_lets_everything_go() {
        let mut pads = Pads::default();
        pads.describe(standard(1, "pad"));
        pads.key(1, key::BUTTON_A, true);
        pads.motion(1, &[(axis::X, 1.0)]);
        pads.key(2, key::BUTTON_A, true);
        pads.rest();
        assert_eq!(one(&pads), GamepadSnapshot::new(one(&pads).id));
        assert!(pads.undescribed.is_empty());
    }

    /// The contract's poll and count read the one list.
    #[test]
    fn a_poll_reads_the_processs_controllers() {
        assert_eq!(connected_gamepads(), 0);
        with_pads(|pads| pads.describe(standard(1, "pad")));
        with_pads(|pads| pads.key(1, key::BUTTON_Y, true));
        assert_eq!(connected_gamepads(), 1);
        assert_eq!(pressed(&Gamepads.poll()[0]), [3]);
    }
}
