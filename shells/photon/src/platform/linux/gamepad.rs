//! Gamepads on Linux through gilrs (evdev), read into core's [`GamepadSnapshot`] as
//! `apple_gamepad` reads GameController on macOS: named buttons, the analog triggers, the sticks
//! up-positive. Mapping to the wire, slots, rate, wait-for-neutral and the frontmost gate are core's
//! (`input_capture.rs`, "Gamepads").
//!
//! The button table is the GTK shell's (`shells/linux/src/gamepad.rs`, W3C Standard order, guide
//! at 16); its thread, slot table and change filter are not carried over, since core's router owns
//! all three now. Polled at core's cadence from the main thread (`Input::poll_gamepads`, and the
//! UI's read while no session is on screen), like the Mac's: each poll first drains gilrs's events,
//! which is what updates its cached state.
//!
//! One `Gilrs` per process, made on first use on the main thread and kept there
//! (thread-local). Without one (no `/dev/input` in a container, no udev) there are no pads, said
//! once in the log; the keyboard and mouse are unaffected.

use std::cell::RefCell;
use std::collections::HashMap;

use gilrs::{Axis, Button, EventType, Gilrs};
use quasar_client_core::input::{GamepadButton, GamepadSnapshot};

/// Each W3C button core names, and gilrs's button for it. The triggers (W3C 6 and 7) are read as
/// their analog value; every other button as pressed or not (`0.0` / `1.0`), as the Mac's
/// `apple_gamepad` sends them.
const BUTTONS: [(GamepadButton, Button); 17] = [
    (GamepadButton::South, Button::South),
    (GamepadButton::East, Button::East),
    // W3C 2 is X on an Xbox pad, which gilrs names by position: West.
    (GamepadButton::West, Button::West),
    (GamepadButton::North, Button::North),
    (GamepadButton::LeftShoulder, Button::LeftTrigger),
    (GamepadButton::RightShoulder, Button::RightTrigger),
    (GamepadButton::LeftTrigger, Button::LeftTrigger2),
    (GamepadButton::RightTrigger, Button::RightTrigger2),
    (GamepadButton::Back, Button::Select),
    (GamepadButton::Start, Button::Start),
    (GamepadButton::LeftStick, Button::LeftThumb),
    (GamepadButton::RightStick, Button::RightThumb),
    (GamepadButton::DpadUp, Button::DPadUp),
    (GamepadButton::DpadDown, Button::DPadDown),
    (GamepadButton::DpadLeft, Button::DPadLeft),
    (GamepadButton::DpadRight, Button::DPadRight),
    (GamepadButton::Guide, Button::Mode),
];

/// What a snapshot reads of one pad: a seam so the mapping is tested without a device (gilrs
/// gives no way to make a `Gamepad`).
pub trait PadRead {
    fn pressed(&self, button: Button) -> bool;
    /// An analog button's value, `0.0..=1.0`.
    fn analog(&self, button: Button) -> f64;
    /// An axis, `-1.0..=1.0`, up-positive for the sticks' y (evdev's and gilrs's sense).
    fn axis(&self, axis: Axis) -> f64;
}

impl PadRead for gilrs::Gamepad<'_> {
    fn pressed(&self, button: Button) -> bool {
        self.is_pressed(button)
    }

    fn analog(&self, button: Button) -> f64 {
        self.button_data(button)
            .map_or(0.0, |data| f64::from(data.value()))
    }

    fn axis(&self, axis: Axis) -> f64 {
        f64::from(self.value(axis))
    }
}

/// One pad as core's snapshot.
pub fn snapshot(id: u64, pad: &impl PadRead) -> GamepadSnapshot {
    let mut snapshot = GamepadSnapshot::new(id);
    for (wire, button) in BUTTONS {
        let value = match wire {
            GamepadButton::LeftTrigger | GamepadButton::RightTrigger => pad.analog(button),
            _ if pad.pressed(button) => 1.0,
            _ => 0.0,
        };
        snapshot.set(wire, value);
    }
    // Up-positive, as `GamepadSnapshot` wants; core negates y for the wire.
    snapshot.left_x = pad.axis(Axis::LeftStickX);
    snapshot.left_y = pad.axis(Axis::LeftStickY);
    snapshot.right_x = pad.axis(Axis::RightStickX);
    snapshot.right_y = pad.axis(Axis::RightStickY);
    snapshot
}

/// A pad's snapshot id: gilrs's id for it (stable while gilrs lives) and how many times that id
/// has been connected, so a pad connected under an id another one had gets a new snapshot id and
/// core does not hand it the old pad's slot without waiting for rest (`apple_gamepad`'s
/// `Retainer` rule, by other means).
pub fn pad_id(gilrs_id: usize, generation: u32) -> u64 {
    (u64::from(generation) << 32) | (gilrs_id as u64 & 0xffff_ffff)
}

thread_local! {
    /// `None`: not tried yet. `Some(None)`: gilrs is unavailable here.
    static GILRS: RefCell<Option<Option<Gilrs>>> = const { RefCell::new(None) };
}

/// Run `f` on the process's gilrs, made on first use; `None` without one.
fn with_gilrs<R>(f: impl FnOnce(&mut Gilrs) -> R) -> Option<R> {
    GILRS.with(|slot| {
        let mut slot = slot.try_borrow_mut().ok()?;
        let gilrs = slot.get_or_insert_with(|| match Gilrs::new() {
            Ok(gilrs) => Some(gilrs),
            Err(error) => {
                crate::log_line!(
                    "photon: controllers are unavailable ({error}); the keyboard and mouse still \
                     work"
                );
                None
            }
        });
        gilrs.as_mut().map(f)
    })
}

/// Reads the connected pads.
#[derive(Debug, Default)]
pub struct Gamepads {
    /// How many times each gilrs id has been connected ([`pad_id`]).
    generations: HashMap<usize, u32>,
}

impl Gamepads {
    /// Every connected pad, in gilrs's order. None without gilrs.
    pub fn poll(&mut self) -> Vec<GamepadSnapshot> {
        let generations = &mut self.generations;
        with_gilrs(|gilrs| {
            while let Some(event) = gilrs.next_event() {
                if event.event == EventType::Connected {
                    *generations.entry(usize::from(event.id)).or_default() += 1;
                }
            }
            gilrs
                .gamepads()
                .map(|(id, pad)| {
                    let id = usize::from(id);
                    snapshot(pad_id(id, generations.get(&id).copied().unwrap_or(0)), &pad)
                })
                .collect()
        })
        .unwrap_or_default()
    }
}

/// How many controllers gilrs sees connected now.
pub fn connected_count() -> usize {
    with_gilrs(|gilrs| gilrs.gamepads().count()).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A pad held in a fixed state.
    #[derive(Default)]
    struct Held {
        pressed: Vec<Button>,
        analog: Vec<(Button, f64)>,
        axes: Vec<(Axis, f64)>,
    }

    impl PadRead for Held {
        fn pressed(&self, button: Button) -> bool {
            self.pressed.contains(&button)
        }

        fn analog(&self, button: Button) -> f64 {
            self.analog
                .iter()
                .find(|(known, _)| *known == button)
                .map_or(0.0, |(_, value)| *value)
        }

        fn axis(&self, axis: Axis) -> f64 {
            self.axes
                .iter()
                .find(|(known, _)| *known == axis)
                .map_or(0.0, |(_, value)| *value)
        }
    }

    #[test]
    fn the_table_is_the_full_standard_layout_in_wire_order() {
        for (index, (wire, _)) in BUTTONS.iter().enumerate() {
            assert_eq!(*wire as usize, index, "{wire:?}");
        }
        let mut gilrs: Vec<Button> = BUTTONS.iter().map(|(_, button)| *button).collect();
        gilrs.sort_by_key(|button| *button as u32);
        gilrs.dedup();
        assert_eq!(gilrs.len(), BUTTONS.len(), "each gilrs button once");
    }

    #[test]
    fn buttons_are_pressed_or_not_and_the_triggers_analog() {
        let pad = Held {
            pressed: vec![Button::South, Button::West, Button::Mode, Button::DPadLeft],
            // A face button's pressure is not sent; the triggers' is.
            analog: vec![
                (Button::South, 0.4),
                (Button::LeftTrigger2, 0.25),
                (Button::RightTrigger2, 1.0),
            ],
            ..Held::default()
        };
        let read = snapshot(9, &pad);
        assert_eq!(read.id, 9);
        let value = |button: GamepadButton| read.buttons[button as usize];
        assert_eq!(value(GamepadButton::South), 1.0);
        assert_eq!(value(GamepadButton::West), 1.0);
        assert_eq!(value(GamepadButton::East), 0.0);
        assert_eq!(value(GamepadButton::Guide), 1.0);
        assert_eq!(value(GamepadButton::DpadLeft), 1.0);
        assert_eq!(value(GamepadButton::LeftTrigger), 0.25);
        assert_eq!(value(GamepadButton::RightTrigger), 1.0);
        assert_eq!(value(GamepadButton::LeftShoulder), 0.0);
    }

    #[test]
    fn the_sticks_keep_gilrs_up_positive_sense() {
        let pad = Held {
            axes: vec![
                (Axis::LeftStickX, -0.5),
                (Axis::LeftStickY, 1.0),
                (Axis::RightStickX, 0.25),
                (Axis::RightStickY, -0.75),
            ],
            ..Held::default()
        };
        let read = snapshot(1, &pad);
        assert_eq!(
            (read.left_x, read.left_y, read.right_x, read.right_y),
            (-0.5, 1.0, 0.25, -0.75)
        );
        // Core negates y for the wire (W3C's down-positive).
        let (_, axes) = read.wire_state();
        assert_eq!(axes, vec![-0.5, -1.0, 0.25, 0.75]);
    }

    #[test]
    fn a_reconnected_id_is_a_new_pad() {
        assert_ne!(pad_id(0, 1), pad_id(0, 2));
        assert_ne!(pad_id(0, 1), pad_id(1, 1));
        assert_eq!(pad_id(3, 0), 3);
    }

    /// With or without a controller (or gilrs) on this machine, a poll reads what is counted.
    #[test]
    fn a_poll_reads_the_connected_pads() {
        let mut pads = Gamepads::default();
        assert_eq!(pads.poll().len(), connected_count());
    }
}
