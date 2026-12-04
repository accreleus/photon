//! Controllers, normalized to the W3C Standard Gamepad layout the wire uses.
//!
//! Backend: **gilrs**, not SDL3 — see `shells/linux/README.md` for the reasoning. gilrs reads
//! evdev directly, so it needs no system library at build time and cannot disagree with whatever
//! SDL the host image happens to ship.
//!
//! It runs on its own thread and writes straight to the policy's input sink, for the same reason
//! the mouse does: a pad sample must never queue behind an in-flight control-plane call. Nothing
//! here is policy — the sink drops input outside playback, and the *release* of a pad that is
//! still holding a trigger when a session ends is `player`'s job (`FocusLost` / the phase exit),
//! not this thread's. What this thread does own is the disconnect case, because only it knows a
//! pad was unplugged.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use gilrs::{Axis, Button, Gilrs};
use quasar_client_core::capability::ControllerInfo;
use quasar_client_core::input::{InputEvent, STANDARD_GAMEPAD_AXES, STANDARD_GAMEPAD_BUTTONS};

use crate::input::SharedInput;

/// Poll cadence. 250 Hz: above every consumer pad's own report rate, so the shell is never the
/// thing adding latency, and cheap because a poll with no change sends nothing.
const POLL_INTERVAL: Duration = Duration::from_millis(4);

/// Smallest change worth a wire message. One 8-bit step: below it the value is indistinguishable
/// from the noise a stick produces sitting still, and sending it would be 250 messages a second
/// of nothing happening.
const CHANGE_EPSILON: f32 = 1.0 / 255.0;

/// W3C Standard Gamepad button order. Index in this array **is** the wire index.
///
/// 6 and 7 are the analog triggers; the host scales them straight into `ABS_Z`/`ABS_RZ`, which is
/// why the wire carries floats and this table reads their continuous value rather than their
/// pressed flag. The guide/home button is W3C 16 (`Mode`, evdev `BTN_MODE`), the last of the
/// contract's 17 buttons.
const W3C_BUTTONS: [Button; STANDARD_GAMEPAD_BUTTONS] = [
    Button::South,
    Button::East,
    Button::West,
    Button::North,
    Button::LeftTrigger,
    Button::RightTrigger,
    Button::LeftTrigger2,
    Button::RightTrigger2,
    Button::Select,
    Button::Start,
    Button::LeftThumb,
    Button::RightThumb,
    Button::DPadUp,
    Button::DPadDown,
    Button::DPadLeft,
    Button::DPadRight,
    Button::Mode,
];

/// The controller list the capability report advertises, kept current by the polling thread.
#[derive(Clone, Default)]
pub struct ConnectedControllers(Arc<Mutex<Vec<ControllerInfo>>>);

impl ConnectedControllers {
    pub fn snapshot(&self) -> Vec<ControllerInfo> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    fn replace(&self, controllers: Vec<ControllerInfo>) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = controllers;
    }
}

/// A running gamepad thread. Dropping it stops the thread.
pub struct GamepadReader {
    stop: Arc<AtomicBool>,
    controllers: ConnectedControllers,
    worker: Option<std::thread::JoinHandle<()>>,
}

impl GamepadReader {
    /// Start reading controllers into `input`.
    ///
    /// `Gilrs` is constructed **inside** the thread that owns it, so the handle never has to
    /// cross a thread boundary — the evdev context is bound to the thread that opened it, and
    /// moving it would be a portability question nobody needs to answer.
    pub fn start(input: SharedInput) -> Result<Self, String> {
        let stop = Arc::new(AtomicBool::new(false));
        let controllers = ConnectedControllers::default();

        let thread_stop = Arc::clone(&stop);
        let thread_controllers = controllers.clone();
        let worker = std::thread::Builder::new()
            .name("photon-gamepad".into())
            .spawn(move || {
                let mut gilrs = match Gilrs::new() {
                    Ok(gilrs) => gilrs,
                    Err(error) => {
                        // Not fatal: a player with no controller — or a container with no
                        // `/dev/input` — must still be able to use the keyboard and mouse.
                        eprintln!(
                            "photon: controllers are unavailable ({error}); \
                             keyboard and mouse still work"
                        );
                        return;
                    }
                };
                let mut slots: SlotTable<gilrs::GamepadId> = SlotTable::default();
                let mut last: Vec<(u32, PadState)> = Vec::new();
                while !thread_stop.load(Ordering::Relaxed) {
                    // Pump the event queue first: gilrs only updates its cached pad state as
                    // events are drained, so polling without this reads yesterday's values.
                    while gilrs.next_event().is_some() {}

                    let mut present: Vec<(u32, PadState)> = Vec::new();
                    let mut advertised: Vec<ControllerInfo> = Vec::new();
                    for (id, pad) in gilrs.gamepads() {
                        let index = slots.slot_for(id);
                        present.push((index, read_pad(&pad)));
                        advertised.push(describe(&pad, index));
                    }

                    for (index, state) in &present {
                        let changed = match last.iter().find(|(slot, _)| slot == index) {
                            Some((_, previous)) => previous.differs_from(state),
                            None => true,
                        };
                        if changed {
                            input.send(&state.to_event(*index));
                        }
                    }

                    // A pad that vanished is released explicitly. Policy releases held input on
                    // focus loss and on every exit from playback, but an unplug while playing is
                    // invisible to it — only this loop can see it, and a virtual pad the host
                    // still believes is holding a trigger keeps the game moving.
                    for (index, _) in &last {
                        if !present.iter().any(|(slot, _)| slot == index) {
                            input.send(&InputEvent::gamepad_zero_state(*index));
                            slots.release(*index);
                        }
                    }

                    last = present;
                    thread_controllers.replace(advertised);
                    std::thread::sleep(POLL_INTERVAL);
                }
            })
            .map_err(|error| format!("could not start the gamepad thread: {error}"))?;

        Ok(GamepadReader {
            stop,
            controllers,
            worker: Some(worker),
        })
    }

    /// The controllers currently connected, for the capability report.
    pub fn controllers(&self) -> ConnectedControllers {
        self.controllers.clone()
    }
}

impl Drop for GamepadReader {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

/// Stable wire indices for pads, assigned lowest-free-first so unplugging pad 0 does not
/// renumber the pad the player is still holding.
///
/// Generic over the id type so the assignment rule can be tested without a `GamepadId`, which
/// gilrs gives no way to construct.
struct SlotTable<Id> {
    assigned: Vec<(Id, u32)>,
}

impl<Id> Default for SlotTable<Id> {
    fn default() -> Self {
        SlotTable {
            assigned: Vec::new(),
        }
    }
}

impl<Id: PartialEq> SlotTable<Id> {
    fn slot_for(&mut self, id: Id) -> u32 {
        if let Some((_, slot)) = self.assigned.iter().find(|(known, _)| *known == id) {
            return *slot;
        }
        let mut candidate = 0;
        while self.assigned.iter().any(|(_, slot)| *slot == candidate) {
            candidate += 1;
        }
        self.assigned.push((id, candidate));
        candidate
    }

    fn release(&mut self, slot: u32) {
        self.assigned.retain(|(_, assigned)| *assigned != slot);
    }
}

/// One pad's complete state, in wire order.
struct PadState {
    buttons: [f32; STANDARD_GAMEPAD_BUTTONS],
    axes: [f32; STANDARD_GAMEPAD_AXES],
}

impl PadState {
    fn differs_from(&self, other: &PadState) -> bool {
        self.buttons
            .iter()
            .zip(other.buttons.iter())
            .any(|(a, b)| (a - b).abs() >= CHANGE_EPSILON)
            || self
                .axes
                .iter()
                .zip(other.axes.iter())
                .any(|(a, b)| (a - b).abs() >= CHANGE_EPSILON)
    }

    fn to_event(&self, index: u32) -> InputEvent {
        InputEvent::Gamepad {
            index,
            buttons: self.buttons.iter().map(|value| f64::from(*value)).collect(),
            axes: self.axes.iter().map(|value| f64::from(*value)).collect(),
        }
    }
}

fn read_pad(pad: &gilrs::Gamepad<'_>) -> PadState {
    let mut buttons = [0.0_f32; STANDARD_GAMEPAD_BUTTONS];
    for (index, button) in W3C_BUTTONS.iter().enumerate() {
        buttons[index] = pad
            .button_data(*button)
            .map(|data| data.value())
            .unwrap_or(0.0);
    }
    PadState {
        buttons,
        axes: [
            pad.value(Axis::LeftStickX),
            // W3C's vertical axes are positive-down; every evdev stick reports positive-up.
            -pad.value(Axis::LeftStickY),
            pad.value(Axis::RightStickX),
            -pad.value(Axis::RightStickY),
        ],
    }
}

/// One entry for `capabilities.input.controllers[]`.
///
/// `haptics` is `false` unconditionally: the report's `haptics` means DualSense-style adaptive
/// triggers, which evdev does not expose and gilrs does not report. Advertising it from a
/// product-name guess would be a claim this client cannot back.
fn describe(pad: &gilrs::Gamepad<'_>, index: u32) -> ControllerInfo {
    ControllerInfo {
        kind: classify(pad.name()),
        rumble: pad.is_ff_supported(),
        haptics: false,
        player: i32::try_from(index).unwrap_or(-1),
    }
}

fn classify(name: &str) -> String {
    let lowered = name.to_lowercase();
    if lowered.contains("dualsense") {
        "dualsense".into()
    } else if lowered.contains("dualshock") || lowered.contains("playstation") {
        "dualshock".into()
    } else if lowered.contains("xbox") {
        "xbox_one".into()
    } else if lowered.contains("switch") || lowered.contains("nintendo") {
        "switch_pro".into()
    } else {
        "generic".into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_wire_button_table_is_the_full_standard_layout() {
        assert_eq!(W3C_BUTTONS.len(), STANDARD_GAMEPAD_BUTTONS);
        assert_eq!(W3C_BUTTONS[0], Button::South);
        // W3C 2 is "X" on an Xbox pad, which gilrs names by position: West.
        assert_eq!(W3C_BUTTONS[2], Button::West);
        assert_eq!(W3C_BUTTONS[3], Button::North);
        // 6 and 7 are the analog triggers.
        assert_eq!(W3C_BUTTONS[6], Button::LeftTrigger2);
        assert_eq!(W3C_BUTTONS[7], Button::RightTrigger2);
    }

    #[test]
    fn slots_are_stable_lowest_free_and_an_unplug_does_not_renumber_the_others() {
        let mut slots: SlotTable<u32> = SlotTable::default();
        assert_eq!(slots.slot_for(10), 0);
        assert_eq!(slots.slot_for(11), 1);
        // Asking again returns the same slot: the wire index a player is holding must not move.
        assert_eq!(slots.slot_for(10), 0);

        slots.release(0);
        assert_eq!(slots.slot_for(11), 1, "the surviving pad keeps its index");
        assert_eq!(slots.slot_for(12), 0, "the freed index is reused");
    }

    #[test]
    fn a_pad_at_rest_reports_no_change_but_a_trigger_press_does() {
        let rest = PadState {
            buttons: [0.0; STANDARD_GAMEPAD_BUTTONS],
            axes: [0.0; STANDARD_GAMEPAD_AXES],
        };
        let mut nudged = PadState {
            buttons: [0.0; STANDARD_GAMEPAD_BUTTONS],
            axes: [0.0; STANDARD_GAMEPAD_AXES],
        };
        nudged.axes[0] = CHANGE_EPSILON / 4.0;
        assert!(!rest.differs_from(&nudged), "stick noise must not be sent");

        nudged.buttons[6] = 0.5;
        assert!(rest.differs_from(&nudged), "a trigger press must be sent");
    }

    #[test]
    fn controller_kinds_come_from_the_product_name_and_default_to_generic() {
        assert_eq!(classify("Sony DualSense Wireless Controller"), "dualsense");
        assert_eq!(classify("Xbox Wireless Controller"), "xbox_one");
        assert_eq!(classify("Some Unknown Pad"), "generic");
    }
}
