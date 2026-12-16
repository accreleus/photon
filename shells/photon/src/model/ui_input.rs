//! A controller driving the app's own UI (not a game): the d-pad and the left stick move focus,
//! A activates, B goes back, the bumpers step through the frame's nav destinations. Pure: it
//! reads core's [`GamepadSnapshot`]s, as the pad poll produces them, and turns their edges into
//! [`UiInput`]s. The model feeds it only while no session is on screen; nothing it reads ever
//! reaches the host (a session's pads go through core's `InputRouter` instead).
//!
//! The rules, the conventions of a console's menus:
//!
//! - A press acts on its edge, once. A pad seen for the first time, or again after a session,
//!   acts only once each button and the stick have been let go: a button still held from the
//!   game (B, say) does not go back the moment the frame appears.
//! - A held direction repeats: the first move at once, then after [`REPEAT_DELAY`], then every
//!   [`REPEAT_EVERY`].
//! - The d-pad wins over the stick. The stick counts once it is pushed past [`STICK_PRESS`] on its
//!   stronger axis, and lets go below [`STICK_RELEASE`], so a stick resting near the threshold
//!   does not chatter.
//! - A (Cross) activates and B (Circle) goes back. With [`UiPad::swap_ab`] the two swap (the
//!   Nintendo layout). The app has no such setting yet (U10, Region & input), so it is off.
//! - X (Square, west) plays the focused game, Y (Triangle, north) goes to Search, Menu / Start
//!   opens the focused game's actions (spec section 4's controller map). They are positions, not
//!   labels: [`UiPad::swap_ab`] leaves them where they are.

use quasar_client_core::timing::{Duration, Instant};
use std::collections::HashMap;

use quasar_client_core::input::{GamepadButton, GamepadSnapshot};

use super::spatial::Direction;

/// What a controller asked of the UI.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UiInput {
    /// Move focus.
    Move(Direction),
    /// Press the focused element.
    Activate,
    /// Go back (the route before, as ⌘[ does).
    Back,
    /// The previous nav destination (LB).
    PreviousSection,
    /// The next nav destination (RB).
    NextSection,
    /// X: Play the focused tile or game page (nothing elsewhere, or where this build cannot play).
    Play,
    /// Y: go to Search (the strip's search field: the palette).
    FocusSearch,
    /// Menu / Start: the focused game's actions (its favourite heart; see
    /// `AppModel::pad_game_actions`).
    GameActions,
    /// Home (Guide): Couch mode (`model::couch::guide`).
    Guide,
}

/// How long a held direction waits before it repeats.
pub const REPEAT_DELAY: Duration = Duration::from_millis(400);
/// How often it repeats after that.
pub const REPEAT_EVERY: Duration = Duration::from_millis(110);
/// How far the stick must be pushed to count as a direction.
pub const STICK_PRESS: f64 = 0.5;
/// How far back it must come to stop counting.
pub const STICK_RELEASE: f64 = 0.3;
/// A button counts as pressed from here (triggers and analogue faces report fractions).
const BUTTON_PRESS: f64 = 0.5;

/// The buttons this mapper reads, besides the d-pad.
const BUTTONS: [GamepadButton; 8] = [
    GamepadButton::South,
    GamepadButton::East,
    GamepadButton::LeftShoulder,
    GamepadButton::RightShoulder,
    GamepadButton::West,
    GamepadButton::North,
    GamepadButton::Start,
    GamepadButton::Guide,
];

#[derive(Debug, Clone)]
struct Pad {
    /// Which of [`BUTTONS`] were down at the last poll.
    held: [bool; BUTTONS.len()],
    /// A button held when the pad was first seen: ignored until it is let go.
    blocked: [bool; BUTTONS.len()],
    /// The direction held at the last poll, and whether it came from the stick.
    direction: Option<(Direction, bool)>,
    /// A direction held when the pad was first seen: ignored until it is let go.
    direction_blocked: bool,
    /// When the held direction moves again.
    next_repeat: Instant,
}

/// Turns pad snapshots into [`UiInput`]s. Keep one per model; [`UiPad::reset`] it whenever the UI
/// stops reading pads (a session starts), so the next read waits for neutral again.
#[derive(Debug, Default)]
pub struct UiPad {
    pads: HashMap<u64, Pad>,
    /// A activates and B goes back when `false` (the default); swapped when `true`.
    pub swap_ab: bool,
}

impl UiPad {
    pub fn new() -> Self {
        Self::default()
    }

    /// How many pads the last poll saw (the HUD's Controller & input section).
    pub fn connected(&self) -> usize {
        self.pads.len()
    }

    /// Forget every pad: the next poll treats each as new (waits for neutral).
    pub fn reset(&mut self) {
        self.pads.clear();
    }

    /// One poll's snapshots, every connected pad; what they asked of the UI since the last poll,
    /// in pad order then button order. Pads not in `pads` are forgotten.
    pub fn feed(&mut self, now: Instant, pads: &[GamepadSnapshot]) -> Vec<UiInput> {
        self.pads
            .retain(|id, _| pads.iter().any(|snapshot| snapshot.id == *id));
        let mut out = Vec::new();
        let swap_ab = self.swap_ab;
        for snapshot in pads {
            let held = BUTTONS.map(|button| snapshot.buttons[button as usize] >= BUTTON_PRESS);
            let Some(pad) = self.pads.get_mut(&snapshot.id) else {
                let direction = direction(snapshot, None);
                self.pads.insert(
                    snapshot.id,
                    Pad {
                        held,
                        blocked: held,
                        direction,
                        direction_blocked: direction.is_some(),
                        next_repeat: now,
                    },
                );
                continue;
            };
            for (index, button) in BUTTONS.iter().enumerate() {
                if !held[index] {
                    pad.blocked[index] = false;
                }
                if held[index] && !pad.held[index] && !pad.blocked[index] {
                    out.push(button_input(*button, swap_ab));
                }
            }
            pad.held = held;

            let now_direction = direction(snapshot, pad.direction);
            if now_direction.is_none() {
                pad.direction_blocked = false;
            }
            let same = now_direction.map(|(d, _)| d) == pad.direction.map(|(d, _)| d);
            pad.direction = now_direction;
            if pad.direction_blocked {
                continue;
            }
            if let Some((direction, _)) = now_direction {
                if !same {
                    out.push(UiInput::Move(direction));
                    pad.next_repeat = now + REPEAT_DELAY;
                } else if now >= pad.next_repeat {
                    out.push(UiInput::Move(direction));
                    pad.next_repeat = now + REPEAT_EVERY;
                }
            }
        }
        out
    }
}

fn button_input(button: GamepadButton, swap_ab: bool) -> UiInput {
    match (button, swap_ab) {
        (GamepadButton::South, false) | (GamepadButton::East, true) => UiInput::Activate,
        (GamepadButton::East, false) | (GamepadButton::South, true) => UiInput::Back,
        (GamepadButton::LeftShoulder, _) => UiInput::PreviousSection,
        (GamepadButton::West, _) => UiInput::Play,
        (GamepadButton::North, _) => UiInput::FocusSearch,
        (GamepadButton::Start, _) => UiInput::GameActions,
        (GamepadButton::Guide, _) => UiInput::Guide,
        _ => UiInput::NextSection,
    }
}

/// The direction a pad holds: the d-pad if any of it is down, else the left stick. `previous`
/// gives the stick its hysteresis: a direction that came from the stick stays until the stick
/// falls below [`STICK_RELEASE`] on that axis. The bool says whether it came from the stick.
fn direction(
    snapshot: &GamepadSnapshot,
    previous: Option<(Direction, bool)>,
) -> Option<(Direction, bool)> {
    let pressed = |button: GamepadButton| snapshot.buttons[button as usize] >= BUTTON_PRESS;
    let dpad = [
        (GamepadButton::DpadUp, Direction::Up),
        (GamepadButton::DpadDown, Direction::Down),
        (GamepadButton::DpadLeft, Direction::Left),
        (GamepadButton::DpadRight, Direction::Right),
    ]
    .into_iter()
    .find(|(button, _)| pressed(*button));
    if let Some((_, direction)) = dpad {
        return Some((direction, false));
    }
    let finite = |v: f64| if v.is_finite() { v } else { 0.0 };
    // y is up-positive (core's convention).
    let (x, y) = (finite(snapshot.left_x), finite(snapshot.left_y));
    if let Some((held, true)) = previous {
        let along = match held {
            Direction::Up => y,
            Direction::Down => -y,
            Direction::Left => -x,
            Direction::Right => x,
        };
        if along >= STICK_RELEASE {
            return Some((held, true));
        }
    }
    if x.abs().max(y.abs()) < STICK_PRESS {
        return None;
    }
    let direction = if y.abs() >= x.abs() {
        if y > 0.0 {
            Direction::Up
        } else {
            Direction::Down
        }
    } else if x > 0.0 {
        Direction::Right
    } else {
        Direction::Left
    };
    Some((direction, true))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pad(id: u64) -> GamepadSnapshot {
        GamepadSnapshot::new(id)
    }

    fn with(id: u64, button: GamepadButton) -> GamepadSnapshot {
        let mut snapshot = pad(id);
        snapshot.set(button, 1.0);
        snapshot
    }

    fn stick(id: u64, x: f64, y: f64) -> GamepadSnapshot {
        GamepadSnapshot {
            left_x: x,
            left_y: y,
            ..pad(id)
        }
    }

    /// A mapper that has seen pad 1 at rest.
    fn ready(start: Instant) -> UiPad {
        let mut ui = UiPad::new();
        assert!(ui.feed(start, &[pad(1)]).is_empty());
        ui
    }

    #[test]
    fn a_press_acts_once_on_its_edge() {
        let t = Instant::now();
        let mut ui = ready(t);
        assert_eq!(
            ui.feed(t, &[with(1, GamepadButton::South)]),
            [UiInput::Activate]
        );
        assert!(ui.feed(t, &[with(1, GamepadButton::South)]).is_empty());
        assert!(ui.feed(t, &[pad(1)]).is_empty());
        assert_eq!(ui.feed(t, &[with(1, GamepadButton::East)]), [UiInput::Back]);
        assert_eq!(
            ui.feed(t, &[with(1, GamepadButton::LeftShoulder)]),
            [UiInput::PreviousSection]
        );
        assert_eq!(
            ui.feed(t, &[with(1, GamepadButton::RightShoulder)]),
            [UiInput::NextSection]
        );
    }

    #[test]
    fn x_plays_y_searches_and_start_opens_the_actions_on_their_edge() {
        let t = Instant::now();
        let mut ui = ready(t);
        assert_eq!(ui.feed(t, &[with(1, GamepadButton::West)]), [UiInput::Play]);
        assert!(ui.feed(t, &[with(1, GamepadButton::West)]).is_empty());
        assert!(ui.feed(t, &[pad(1)]).is_empty());
        assert_eq!(
            ui.feed(t, &[with(1, GamepadButton::North)]),
            [UiInput::FocusSearch]
        );
        assert!(ui.feed(t, &[pad(1)]).is_empty());
        assert_eq!(
            ui.feed(t, &[with(1, GamepadButton::Start)]),
            [UiInput::GameActions]
        );
        // Positions, not labels: swapping A and B leaves them.
        assert!(ui.feed(t, &[pad(1)]).is_empty());
        ui.swap_ab = true;
        assert_eq!(ui.feed(t, &[with(1, GamepadButton::West)]), [UiInput::Play]);
        assert!(ui.feed(t, &[pad(1)]).is_empty());
        assert_eq!(
            ui.feed(t, &[with(1, GamepadButton::North)]),
            [UiInput::FocusSearch]
        );
        // Held from the game when the pad is first seen: ignored until let go.
        let mut fresh = UiPad::new();
        assert!(fresh.feed(t, &[with(1, GamepadButton::West)]).is_empty());
        assert!(fresh.feed(t, &[with(1, GamepadButton::West)]).is_empty());
    }

    #[test]
    fn swapping_a_and_b_swaps_activate_and_back() {
        let t = Instant::now();
        let mut ui = ready(t);
        ui.swap_ab = true;
        assert_eq!(
            ui.feed(t, &[with(1, GamepadButton::South)]),
            [UiInput::Back]
        );
        assert_eq!(
            ui.feed(t, &[with(1, GamepadButton::East)]),
            [UiInput::Activate]
        );
    }

    #[test]
    fn a_new_pad_waits_for_neutral() {
        let t = Instant::now();
        let mut ui = UiPad::new();
        // B still held from the game when the frame comes back: nothing.
        assert!(ui.feed(t, &[with(1, GamepadButton::East)]).is_empty());
        assert!(ui.feed(t, &[with(1, GamepadButton::East)]).is_empty());
        assert!(ui.feed(t, &[pad(1)]).is_empty());
        assert_eq!(ui.feed(t, &[with(1, GamepadButton::East)]), [UiInput::Back]);

        // The stick held over: no move, and no repeat later, until it is let go.
        let mut ui = UiPad::new();
        assert!(ui.feed(t, &[stick(1, 0.0, 1.0)]).is_empty());
        assert!(ui
            .feed(t + Duration::from_secs(2), &[stick(1, 0.0, 1.0)])
            .is_empty());
        assert!(ui.feed(t, &[stick(1, 0.0, 0.0)]).is_empty());
        assert_eq!(
            ui.feed(t, &[stick(1, 0.0, 1.0)]),
            [UiInput::Move(Direction::Up)]
        );

        // After a reset (a session started and ended), the same.
        ui.reset();
        assert!(ui.feed(t, &[with(1, GamepadButton::South)]).is_empty());
    }

    #[test]
    fn a_held_direction_repeats() {
        let t = Instant::now();
        let mut ui = ready(t);
        let down = [with(1, GamepadButton::DpadDown)];
        assert_eq!(ui.feed(t, &down), [UiInput::Move(Direction::Down)]);
        assert!(ui.feed(t + REPEAT_DELAY / 2, &down).is_empty());
        assert_eq!(
            ui.feed(t + REPEAT_DELAY, &down),
            [UiInput::Move(Direction::Down)]
        );
        assert!(ui
            .feed(t + REPEAT_DELAY + REPEAT_EVERY / 2, &down)
            .is_empty());
        assert_eq!(
            ui.feed(t + REPEAT_DELAY + REPEAT_EVERY, &down),
            [UiInput::Move(Direction::Down)]
        );
        // A new direction moves at once.
        assert_eq!(
            ui.feed(
                t + REPEAT_DELAY + REPEAT_EVERY,
                &[with(1, GamepadButton::DpadRight)]
            ),
            [UiInput::Move(Direction::Right)]
        );
    }

    #[test]
    fn the_stick_has_a_threshold_and_hysteresis_and_the_dpad_wins() {
        let t = Instant::now();
        let mut ui = ready(t);
        assert!(
            ui.feed(t, &[stick(1, 0.4, 0.0)]).is_empty(),
            "below the press"
        );
        assert_eq!(
            ui.feed(t, &[stick(1, 0.6, 0.1)]),
            [UiInput::Move(Direction::Right)]
        );
        // Drifting back to 0.35 still holds Right: no second move.
        assert!(ui.feed(t, &[stick(1, 0.35, 0.0)]).is_empty());
        assert!(ui.feed(t, &[stick(1, 0.2, 0.0)]).is_empty(), "released");
        assert_eq!(
            ui.feed(t, &[stick(1, 0.6, 0.0)]),
            [UiInput::Move(Direction::Right)]
        );
        // y is up-positive.
        assert!(ui.feed(t, &[pad(1)]).is_empty());
        assert_eq!(
            ui.feed(t, &[stick(1, 0.1, -0.9)]),
            [UiInput::Move(Direction::Down)]
        );
        let mut both = stick(1, 0.1, -0.9);
        both.set(GamepadButton::DpadLeft, 1.0);
        assert_eq!(ui.feed(t, &[both]), [UiInput::Move(Direction::Left)]);
        let nan = stick(1, f64::NAN, f64::NAN);
        assert!(ui.feed(t, &[pad(1)]).is_empty());
        assert!(ui.feed(t, &[nan]).is_empty(), "a non-finite axis is rest");
    }

    #[test]
    fn pads_are_independent_and_a_gone_pad_is_forgotten() {
        let t = Instant::now();
        let mut ui = UiPad::new();
        ui.feed(t, &[pad(1), pad(2)]);
        assert_eq!(
            ui.feed(
                t,
                &[with(1, GamepadButton::South), with(2, GamepadButton::East)]
            ),
            [UiInput::Activate, UiInput::Back]
        );
        // Pad 2 unplugged and plugged back in with B held: new, so it waits.
        ui.feed(t, &[pad(1)]);
        assert!(ui
            .feed(t, &[pad(1), with(2, GamepadButton::East)])
            .is_empty());
    }
}
