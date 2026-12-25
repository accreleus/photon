//! Input capture lifecycle: one state machine for every shell (P06-040).
//!
//! Before this module the macOS, iOS and Linux shells each kept their own copy of "is input
//! captured", and each decided for itself what Escape, the release chord, focus loss and a HUD
//! summon did to it (architecture review 2026-09-04). The copies drifted: the Linux shell never
//! told the core it had captured at all, so the core's forwarding gate dropped every key it sent.
//!
//! The shell's job is now to **report** what happened ([`CaptureEvent`]) and **render** what the
//! policy decided ([`CaptureOutcome`]): hide and lock the cursor, consume a key, open the HUD.
//! Everything else is decided here.
//!
//! ## States
//!
//! The web client's model (`capture.ts`): `captured` is the send gate for keyboard, buttons and
//! scroll; `pointerLocked` says whether the pointer is also locked for relative motion. A device
//! with no pointer lock (iPadOS without a mouse, GTK4 on Linux) still captures, it just never
//! locks the pointer. That gives three states, not two booleans with a fourth impossible
//! combination:
//!
//! - [`CaptureState::Released`]: the local UI owns keyboard and mouse; nothing is forwarded.
//! - [`CaptureState::Captured`]: keyboard and mouse go to the host; the pointer is not locked.
//! - [`CaptureState::PointerLocked`]: as `Captured`, and the shell has hidden and locked the
//!   cursor so relative motion is unbounded.
//!
//! Gamepads are deliberately **not** gated by capture: pad forwarding follows the shell's
//! frontmost / session-visible rule (CONNECT-SPEC step 9). They are, however, zeroed whenever
//! capture is released, along with every held key and button (see [`CaptureOutcome::release_held`]).
//!
//! ## Escape
//!
//! On the web, Escape always breaks pointer lock unless the browser granted Keyboard Lock, in
//! which case Escape reaches the game. A native desktop app is in the Keyboard Lock position: the
//! owner's decision (2026-09-07) is that Escape belongs to the game on macOS, and ⌃⌥⇧Z is the way
//! out. The shell says which position it is in when it engages ([`CaptureEvent::Engage`]'s
//! `keyboard_lock`), and the policy applies the matching rule.
//!
//! # The input router: every game-input rule, decided once
//!
//! [`InputRouter`] sits between a shell's raw events ([`RawInput`], [`GamepadSnapshot`]) and
//! [`crate::player::InputSink`] (through [`InputTarget`]). A shell reports what its platform gave
//! it and does what the router answers ([`Disposition`], plus the capture state to render); it
//! decides nothing. ADR-0004 moves this policy here as the GPUI shell replaces the Swift and GTK
//! ones; where those shells disagreed, the macOS reference client's behaviour is kept unless the
//! protocol says otherwise, and every exception is argued below. Each rule has a test in this
//! module named after it; the disagreements have `disagreement_*` tests.
//!
//! ## Mouse
//!
//! - **Relative while the pointer is locked, absolute while captured without a lock.** One rule,
//!   selected by the capture state, so both wire forms exist but never at once:
//!   [`CaptureState::PointerLocked`] sends `mm` from pointer deltas and ignores positions;
//!   [`CaptureState::Captured`] (a platform with no pointer lock: GTK4, iPadOS without a mouse)
//!   sends `ma` from positions over the picture and ignores deltas; released sends neither. The
//!   macOS shell was relative-only and Linux absolute-only (ADR-0004 names this disagreement);
//!   the web client sends no motion at all without pointer lock. A desktop shell that can lock
//!   the pointer (macOS) always engages with `pointer_lock`, so it only ever sends `mm`.
//! - **Relative scaling.** Deltas arrive in points and are multiplied by stream pixels per point
//!   ([`VideoGeometry::pixels_per_point`]: the aspect-fit ratio `max(stream / shown box)` once
//!   the stream size is known, as the macOS Swift shell does, the backing scale before; #335),
//!   forwarded unrounded, and a move that is zero on both axes is not sent. `protocol/input.md`
//!   puts `mm` in compositor pixels. PR #312 (ACC-63) adds a compositor transform in `InputSink`
//!   once a shell reports a view geometry; a shell that reports one must stop scaling here.
//! - **Absolute mapping.** Position over the aspect-fit picture rect, normalised to `0..=1` and
//!   clamped, so a position in a letterbox bar lands on the picture's edge: the Linux shell's
//!   `absolute_motion_contained`, the only shell that had one.
//! - **Buttons.** [`crate::keymap::button_from_macos`]: 0 left `0x110`, 1 right `0x111`, 2 to 7
//!   onto `0x112..=0x117`; other numbers are swallowed and not sent. The one table (core stopped
//!   at 4, the retired Swift shell at 7; the Swift range is kept). A button-up is sent only when its
//!   press was (see "Releases" below).
//! - **Scroll.** [`crate::keymap::scroll_units`]: precise deltas 1:1, line deltas × 40, sign
//!   unchanged, never rounded, and an event that is zero on both axes is not sent: the macOS
//!   client's units, kept as they were. The contract's unit is the high-resolution wheel unit
//!   (`protocol/input.md`), where 120 is one notch, which is what Linux's 120 per GTK detent
//!   sent; whether macOS moves to it is a follow-up's decision, not this one's. Linux also sent
//!   zero events; those are not sent.
//!
//! ## Keyboard
//!
//! - Keys are the platform keycode through [`crate::keymap`] (macOS `kVK_*`, positional; on
//!   Linux the evdev code itself, with modifier flags the shell keeps per key). A key with no
//!   evdev code is swallowed and not sent.
//! - **Auto-repeat is dropped**; the host compositor repeats (macOS). Linux forwarded repeats.
//! - **Modifiers** come from the modifier key's own left/right bit
//!   ([`crate::keymap::modifier_down`]), so both sides are tracked. **Caps Lock** is a lock: each
//!   change of the lock state is sent as a press and a release of `KEY_CAPSLOCK` (macOS). Linux
//!   sent raw hardware make/break.
//! - **Releases.** A key-up or button-up is sent if and only if the host holds its press, whatever
//!   the capture state; otherwise it belongs to the local UI. What the host holds is one record,
//!   [`HeldInput`], kept by `InputSink` beside every send and release burst; the router asks it
//!   ([`InputTarget::with_held`]) and keeps no copy. That one rule covers the click that engaged
//!   capture (its press went to the UI, so its release does too), a chord's key, a key pressed
//!   before capture, and a key a failed release burst left down on the host (its key-up is then
//!   the one event that can lift it, so it goes out after capture has gone). The macOS shell sent
//!   every release, pressed or not.
//!
//! ## Chords and client keys (only while captured)
//!
//! - **⌃⌥⇧Z releases capture** ([`CaptureEvent::DeliberateRelease`]). **⌃⌥⇧Q summons the HUD**
//!   ([`CaptureEvent::SummonHud`], which also releases). Both match the web client. Linux ended
//!   the session on ⌃⌥⇧Q; that is dropped: ending a session is a HUD action, not a chord. A chord
//!   matches when exactly Control, Option and Shift are held (either side) and Command is not,
//!   as on macOS (Linux matched any superset). The chord key is never sent.
//! - **Escape belongs to the game** on a shell that engages with `keyboard_lock` (every desktop
//!   shell); see "Escape" above.
//! - **Command-Q always reaches the local UI** on macOS, captured or not
//!   ([`crate::keymap::is_client_shortcut`]), so the app can always be quit. The macOS shell
//!   forwarded it to the game while captured. Nothing else is reserved. Linux reserves nothing:
//!   its Quit is Control-Q, and Control is a game key (crouch), so a captured Control-Q is the
//!   game's; quitting while captured goes through the release chord or the HUD.
//! - The macOS shell's ⇧S performance chord and Linux's F11 fullscreen key are not carried over:
//!   ⇧S is a key games use, and a fullscreen key is the shell's own window binding, not a capture
//!   chord.
//!
//! ## Capture lifecycle
//!
//! - **Click to capture.** The shell calls [`InputRouter::engage`] for a primary click on the
//!   picture; that click goes to the local UI, not the game (both shells).
//! - **Auto-capture when playback starts**, at most once per session id, if the window is key
//!   (both shells). "Playback started" is core's input gate ([`InputFlow`], read through the
//!   target by [`InputRouter::sync`]), not a phase a shell compares. A reattach closes and reopens
//!   that gate for the same session and does not capture again, so a capture the player released
//!   (⌃⌥⇧Z, the HUD) stays released through a network blip; a new session may capture again.
//! - **Input may flow** while core's gate is open: playback, and a signaling-only recovery while
//!   the picture keeps moving (`background_media_active`), when pads keep being forwarded.
//! - **Focus.** Input flows only while the window is key. Losing key status reports
//!   [`CaptureEvent::FocusLost`]: capture is released and every held key, button and pad is
//!   released on the host (the existing rule above, POL-13). Regaining it does not recapture.
//!
//! ## Gamepads
//!
//! - **Not gated by capture; gated by the window being key** (macOS `NSApp.isActive`; tvOS's
//!   scene-active rule is the same idea; Linux had no gate). The web client gates pads on
//!   capture; a controller-only player never clicks, so the native rule stays.
//! - **Mapping.** [`GamepadSnapshot::wire_state`]: W3C Standard order, 17 buttons (`0..=1`,
//!   triggers analog, the guide button at 16), 4 axes `[LX, LY, RX, RY]` with y negated to
//!   down-positive, clamped, no deadzone. 17 is what the macOS and tvOS shells sent and what
//!   `protocol/input.md` allows (W3C Standard layout); Linux sent 16. The release burst's zero
//!   state ([`InputEvent::gamepad_zero_state`]) and the wait-for-neutral check are 17 wide too, so
//!   a held guide button is released and waited out like any other.
//! - **Numbers** (`gp.i`, protocol amendment 80, #343). Up to [`MAX_GAMEPADS`] pads, numbered
//!   densely: a new pad takes the next number, and when one is unplugged every pad above it moves
//!   down by one, so the numbers are always `0..n` and a lone pad is `0` (the web client's rule,
//!   accreleus/quasar#1428). Each number from the freed one upwards rests on the host first, and
//!   a pad that moved is sent again under its new number. A fifth pad is ignored (macOS). The
//!   node agent presents one pad, `0`, and drops other numbers; that is the host's limit, and
//!   this numbering is what keeps a lone pad working there.
//! - **Send on change, at most [`GAMEPAD_SEND_HZ`] per pad.** A state equal to the last one sent
//!   is not sent; a change inside the interval is held and the newest state goes out when the
//!   interval ends ([`InputRouter::tick`] or the next snapshot). Exact comparison (macOS; Linux
//!   used a 1/255 epsilon). A new pad's first rest state is sent once, which announces the pad.
//! - **No periodic resend.** tvOS resent at 60 Hz to cover a lost packet, but the input channel
//!   is reliable and ordered by default (`protocol/input.md`): a lost message is retransmitted by
//!   SCTP and everything behind it waits for it, so a resend cannot overtake the loss and only
//!   adds traffic. macOS and Linux did not resend. That holds for the default channel only. The
//!   agent's legacy mode (`QUASAR_INPUT_CHANNEL_MODE=legacy`, unreliable and unordered, kept as an
//!   A/B fallback) does not retransmit: a lost `gp` leaves the host on the previous state until
//!   the pad next changes, so a stick held still can stay at a stale value and a lost release can
//!   leave a button down until the next change or release burst. Accepted for a fallback mode.
//! - **Wait for neutral.** A pad is not forwarded until it has been seen at rest (every button
//!   ≤ 0.05, every axis |v| < 0.15, tvOS's thresholds) when it first appears and after any time
//!   the host's copy of it was zeroed: focus loss, a HUD summon, a release burst. Otherwise the
//!   press that brought the player back (the A that closed a dialog, a stick held through a
//!   Command-Tab) lands on the game as a new press. This is tvOS's rule, kept over macOS (which
//!   resumed with whatever was held) because the macOS client already applies the same principle
//!   to the mouse (the engaging click is never forwarded) and nothing in the protocol argues the
//!   other way.
//! - **Unplug.** A pad that disappears gets a zero state if the host's last copy of it was not
//!   at rest, and its index is freed for the next pad (macOS and Linux).
//! - **Menu hold.** Holding Start (W3C 9) on pad 0 for [`MENU_HOLD`] summons the HUD (macOS: pad
//!   0, 0.5 s; tvOS the same hold). The Start press itself is still forwarded.

use crate::timing::{Duration, Instant};
use std::collections::{BTreeMap, BTreeSet};

use crate::input::{
    GamepadButton, GamepadSnapshot, InputEvent, InputPlatform, RawInput, VideoGeometry,
    STANDARD_GAMEPAD_AXES, STANDARD_GAMEPAD_BUTTONS,
};
use crate::keymap;
use uuid::Uuid;

/// Where input capture stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CaptureState {
    /// The local UI owns keyboard and mouse. Nothing but gamepad state reaches the host.
    #[default]
    Released,
    /// Keyboard and mouse go to the host. The pointer is not locked: the device has no pointer
    /// lock, or the shell did not ask for one.
    Captured,
    /// Keyboard and mouse go to the host, and the shell holds the pointer hidden and locked.
    PointerLocked,
}

impl CaptureState {
    /// Whether keyboard and mouse events may be forwarded to the host.
    pub fn forwards_keyboard_and_mouse(self) -> bool {
        !matches!(self, CaptureState::Released)
    }
}

/// Something that happened to capture, reported by a shell.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaptureEvent {
    /// The user asked to capture: a click on the video, the capture button, or the shell's own
    /// auto-capture when playback starts. Ignored outside playback.
    Engage {
        /// The shell can and will hide and lock the pointer.
        pointer_lock: bool,
        /// Escape reaches the game while captured (a native desktop app, or a browser holding
        /// Keyboard Lock). When `false`, Escape releases capture.
        keyboard_lock: bool,
    },
    /// Escape was pressed while the shell's capture-time key path was active.
    Escape,
    /// The platform took the pointer lock away on its own (a compositor breaking a pointer
    /// constraint, a browser handling Escape itself).
    PointerLockLost,
    /// The deliberate release: ⌃⌥⇧Z, or the capture button while captured. Always the client's;
    /// the host never sees the chord.
    DeliberateRelease,
    /// Summon the HUD: ⌃⌥⇧Q, the controller guide chord, a three-finger tap, Play/Pause on tvOS.
    /// Releases capture, because the HUD needs the pointer.
    SummonHud,
    /// The window or app lost focus, or the play surface is going away.
    FocusLost,
}

/// What the policy decided about one [`CaptureEvent`]. The shell renders it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CaptureOutcome {
    /// The state after the event. The shell locks or frees the pointer to match.
    pub state: CaptureState,
    /// The key that triggered the event belongs to the client and must not be forwarded.
    pub consumed: bool,
    /// The shell should open the HUD.
    pub open_hud: bool,
    /// Everything the host still believes is held must be released: a key-up for every held key
    /// and button, and a zeroed `gp` for each pad. The policy acts on this itself; shells read it
    /// only to clear their own de-duplication state.
    pub release_held: bool,
}

/// The capture state machine. Pure: no I/O, no clock, no locks.
#[derive(Debug, Clone, Default)]
pub struct CapturePolicy {
    state: CaptureState,
    keyboard_lock: bool,
}

impl CapturePolicy {
    pub fn new() -> Self {
        Self::default()
    }

    /// The current state.
    pub fn state(&self) -> CaptureState {
        self.state
    }

    /// Apply one event. `playing` is whether a stream is live: capture cannot be engaged without
    /// one, because there is nothing to send input to.
    pub fn handle(&mut self, event: CaptureEvent, playing: bool) -> CaptureOutcome {
        let captured = self.state.forwards_keyboard_and_mouse();
        match event {
            CaptureEvent::Engage {
                pointer_lock,
                keyboard_lock,
            } => {
                if playing {
                    self.state = if pointer_lock {
                        CaptureState::PointerLocked
                    } else {
                        CaptureState::Captured
                    };
                    self.keyboard_lock = keyboard_lock;
                }
                self.outcome(false, false, false)
            }
            CaptureEvent::Escape => {
                if captured && !self.keyboard_lock {
                    self.release();
                    self.outcome(true, false, true)
                } else {
                    // Captured with keyboard lock: Escape is the game's. Released: the shell is not
                    // forwarding anyway, and the local UI may want the key.
                    self.outcome(false, false, false)
                }
            }
            CaptureEvent::PointerLockLost => {
                if self.state == CaptureState::PointerLocked {
                    self.release();
                    self.outcome(false, false, true)
                } else {
                    self.outcome(false, false, false)
                }
            }
            CaptureEvent::DeliberateRelease => {
                if captured {
                    self.release();
                }
                self.outcome(true, false, captured)
            }
            // A summon always releases what is held, captured or not: the HUD is about to take the
            // pad as well, and a pad is forwarded whether or not capture is engaged.
            CaptureEvent::SummonHud => {
                self.release();
                self.outcome(true, true, true)
            }
            // Focus loss always releases: pads are forwarded while released, so "nothing is
            // captured" does not mean "nothing is held".
            CaptureEvent::FocusLost => {
                self.release();
                self.outcome(false, false, true)
            }
        }
    }

    /// Drop capture without an event: playback ended. The exit path that ended it already
    /// released whatever was held, so this only closes the gate.
    pub fn end_playback(&mut self) {
        self.release();
    }

    /// The pre-P06-040 entry point, kept for shells that still report a bare bit
    /// (`set_input_capture_active`). Sets the state directly and never releases anything held.
    pub fn set_active(&mut self, active: bool) {
        self.state = if active {
            CaptureState::Captured
        } else {
            CaptureState::Released
        };
    }

    fn release(&mut self) {
        self.state = CaptureState::Released;
    }

    fn outcome(&self, consumed: bool, open_hud: bool, release_held: bool) -> CaptureOutcome {
        CaptureOutcome {
            state: self.state,
            consumed,
            open_hud,
            release_held,
        }
    }
}

// --- The input router -------------------------------------------------------------------------

/// At most this many pads are forwarded at once; indices `0..MAX_GAMEPADS`.
pub const MAX_GAMEPADS: usize = 4;
/// The per-pad send cap.
pub const GAMEPAD_SEND_HZ: u32 = 250;
/// `1 / GAMEPAD_SEND_HZ`.
pub const GAMEPAD_MIN_INTERVAL: Duration = Duration::from_millis(1000 / GAMEPAD_SEND_HZ as u64);
/// How long Start must be held on pad 0 to summon the HUD.
pub const MENU_HOLD: Duration = Duration::from_millis(500);
/// A button at or below this is at rest, for wait-for-neutral.
pub const NEUTRAL_BUTTON_MAX: f64 = 0.05;
/// An axis whose magnitude is below this is at rest, for wait-for-neutral.
pub const NEUTRAL_AXIS_MAX: f64 = 0.15;

const KEY_ESC: u32 = 1;
const KEY_Q: u32 = 16;
const KEY_Z: u32 = 44;
const KEY_CAPSLOCK: u32 = 58;

/// One pad's `gp` arrays: buttons, then axes.
pub type PadState = (Vec<f64>, Vec<f64>);

/// Everything the host currently believes is held down: **the one record of it**.
///
/// A key, button or pad axis the host thinks is still engaged keeps acting on the game after the
/// user has alt-tabbed away, lost the connection, or been taken over. [`crate::player::InputSink`]
/// records every press it puts on the wire here, and releases them on every exit from playback
/// (POL-13), because the shell does not know when the transport dropped. The router keeps no copy:
/// it asks this record, through [`InputTarget::with_held`], whether a release has a press on the
/// host to release. Two copies cleared on different signals were how a key could stay down on the
/// host while the router had forgotten it (PR #333 review).
#[derive(Debug, Default, Clone)]
pub struct HeldInput {
    keys: BTreeSet<u32>,
    buttons: BTreeSet<u32>,
    /// Every pad that has reported since the last release, by index, with the last state the host
    /// got. A resting pad stays listed so the release burst zeroes **each** pad, not only the ones
    /// caught mid-press (P06-040): a pad whose last delivered sample was at rest may still have a
    /// newer, engaged sample the shell had not sent yet when capture went away.
    pads: BTreeMap<u32, PadState>,
    /// The host session these presses went to. The record describes exactly one: when another
    /// begins, whatever is left here belongs to a host that can no longer be reached
    /// ([`HeldInput::begin_session`]).
    session: Option<Uuid>,
}

impl HeldInput {
    /// Make `session` the host this record describes. The same session (a reattach) keeps the
    /// record: its host still holds every press in it. A different one drops it, because there is
    /// no host left to release it on. Returns whether anything was dropped, so the caller can
    /// count it as a release (the pads' host copies are gone, so each waits for rest again).
    pub fn begin_session(&mut self, session: Uuid) -> bool {
        if self.session == Some(session) {
            return false;
        }
        let dropped = !self.is_empty();
        *self = HeldInput {
            session: Some(session),
            ..HeldInput::default()
        };
        dropped
    }

    /// The host session this record describes, once one has begun.
    pub fn session(&self) -> Option<Uuid> {
        self.session
    }

    /// Drop the whole record, silently: its host can never be told anything again (sign-out, the
    /// session ended and cannot be resumed, a launch that never reached a session). Returns
    /// whether anything was dropped, which the caller counts as a release like
    /// [`HeldInput::begin_session`]'s drop.
    pub fn forget_host(&mut self) -> bool {
        let dropped = !self.is_empty();
        *self = HeldInput::default();
        dropped
    }

    /// How many keys, buttons and pads the host still believes are down.
    pub fn held_count(&self) -> usize {
        self.keys.len() + self.buttons.len() + self.pads.values().filter(|s| !is_zero(s)).count()
    }

    /// Record one outbound event. Only press/release state is retained; motion carries no held
    /// state.
    pub fn observe(&mut self, event: &InputEvent) {
        match event {
            InputEvent::Key { code, pressed } => {
                if *pressed {
                    self.keys.insert(*code);
                } else {
                    self.keys.remove(code);
                }
            }
            InputEvent::MouseButton { button, pressed } => {
                if *pressed {
                    self.buttons.insert(*button);
                } else {
                    self.buttons.remove(button);
                }
            }
            InputEvent::Gamepad {
                index,
                buttons,
                axes,
            } => {
                self.pads.insert(*index, (buttons.clone(), axes.clone()));
            }
            _ => {}
        }
    }

    pub fn is_empty(&self) -> bool {
        self.keys.is_empty() && self.buttons.is_empty() && self.pads.is_empty()
    }

    /// Whether the host holds key `code`: its press went out and its release has not.
    pub fn key_held(&self, code: u32) -> bool {
        self.keys.contains(&code)
    }

    /// Whether the host holds mouse button `button`.
    pub fn button_held(&self, button: u32) -> bool {
        self.buttons.contains(&button)
    }

    /// The last state pad `index` was sent since the last release burst; `None` when it has not
    /// been sent since (never, or the burst zeroed it and forgot it).
    pub fn pad_state(&self, index: u32) -> Option<&PadState> {
        self.pads.get(&index)
    }

    /// `event` is the key-up or button-up of a press the host holds.
    pub fn releases_a_held_press(&self, event: &InputEvent) -> bool {
        match event {
            InputEvent::Key {
                code,
                pressed: false,
            } => self.key_held(*code),
            InputEvent::MouseButton {
                button,
                pressed: false,
            } => self.button_held(*button),
            _ => false,
        }
    }

    /// The release burst: an up event for every held key and button, then a full zero-state for
    /// every pad that has reported since the last release.
    ///
    /// It does **not** clear the held set. Clearing up front and then sending meant a burst that
    /// failed halfway left the host holding keys that policy had already forgotten, with nothing
    /// left to retry (P92-7). The caller forgets each entry only once its release is on the wire.
    ///
    /// Order is deterministic — keys ascending, buttons ascending, pads ascending — because it is
    /// a wire sequence a test can pin, not an incidental iteration order.
    pub fn release_burst(&self) -> Vec<InputEvent> {
        let mut burst = Vec::with_capacity(self.keys.len() + self.buttons.len() + self.pads.len());
        for code in &self.keys {
            burst.push(InputEvent::Key {
                code: *code,
                pressed: false,
            });
        }
        for button in &self.buttons {
            burst.push(InputEvent::MouseButton {
                button: *button,
                pressed: false,
            });
        }
        for index in self.pads.keys() {
            burst.push(InputEvent::gamepad_zero_state(*index));
        }
        burst
    }

    /// Forget the entry a successfully-sent release event covers.
    pub fn forget(&mut self, released: &InputEvent) {
        match released {
            InputEvent::Key { code, .. } => {
                self.keys.remove(code);
            }
            InputEvent::MouseButton { button, .. } => {
                self.buttons.remove(button);
            }
            InputEvent::Gamepad { index, .. } => {
                self.pads.remove(index);
            }
            _ => {}
        }
    }
}

/// Core's input gate, as a router reads it ([`crate::player::InputSink::flow`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct InputFlow {
    /// Input is forwarded at all: the session is playing, or recovering its signaling while the
    /// picture keeps moving (`background_media_active`). Core's definition, not a phase the shell
    /// compares: a shell that said "not playing" during that recovery stopped its pads for it.
    pub open: bool,
    /// The session the gate belongs to.
    pub session: Option<Uuid>,
    /// How many release bursts have run. A change means the host's copy of every pad was zeroed,
    /// so every pad waits to be seen at rest again.
    pub releases: u64,
}

/// Where the router sends: [`crate::player::InputSink`] in a shell, a recorder in tests.
pub trait InputTarget {
    /// Send one wire event. The target applies its own gates (playback, capture for keyboard and
    /// mouse) and drops what they refuse.
    fn send(&self, event: &InputEvent) -> Result<(), String>;
    /// Apply one capture event, releasing on the host whatever the outcome says.
    fn capture(&self, event: CaptureEvent) -> CaptureOutcome;
    /// The capture state now.
    fn capture_state(&self) -> CaptureState;
    /// Core's input gate now.
    fn flow(&self) -> InputFlow;
    /// Read the one record of what the host holds ([`HeldInput`]).
    fn with_held<R>(&self, read: impl FnOnce(&HeldInput) -> R) -> R;
}

/// What the shell does with the native event it reported.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Disposition {
    /// The game got it, or the client consumed it: the local UI must not see it.
    Swallow,
    /// The local UI owns it.
    PassToUi,
}

/// The router's answer for one report.
#[derive(Debug, Clone, PartialEq)]
pub struct Routed {
    pub disposition: Disposition,
    /// Set when the report changed capture (or tried to): the shell renders it (cursor lock,
    /// hint, HUD).
    pub capture: Option<CaptureOutcome>,
    /// The first send that failed, for the shell's log.
    pub error: Option<String>,
}

impl Routed {
    fn with(disposition: Disposition) -> Self {
        Routed {
            disposition,
            capture: None,
            error: None,
        }
    }

    fn pass() -> Self {
        Self::with(Disposition::PassToUi)
    }

    fn swallow() -> Self {
        Self::with(Disposition::Swallow)
    }

    /// Fold `other`'s capture outcome and error into this one, keeping this disposition.
    fn merge(&mut self, other: Routed) {
        if other.capture.is_some() {
            self.capture = other.capture;
        }
        if self.error.is_none() {
            self.error = other.error;
        }
    }
}

/// What a shell can do when it engages capture.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EngageMode {
    /// The shell hides and locks the pointer, so motion is relative.
    pub pointer_lock: bool,
    /// Escape reaches the game while captured.
    pub keyboard_lock: bool,
}

impl EngageMode {
    /// A desktop shell that can lock the pointer (macOS).
    pub const DESKTOP: EngageMode = EngageMode {
        pointer_lock: true,
        keyboard_lock: true,
    };
    /// A desktop shell with no pointer lock (GTK4 on Linux): absolute motion.
    pub const NO_POINTER_LOCK: EngageMode = EngageMode {
        pointer_lock: false,
        keyboard_lock: true,
    };
}

/// How often to poll pads while none is known: often enough that a pad plugged in mid-session is
/// picked up within a frame or six, rarely enough to cost nothing.
pub const GAMEPAD_DISCOVERY_INTERVAL: Duration = Duration::from_millis(100);

/// How often a shell should poll its pads, or `None` for not at all.
///
/// - Not at all while input cannot flow (`input_open`: a session, and core's gate open), or while
///   the window is not key: pads are not forwarded then, and focus loss already released them.
/// - At the send cap ([`GAMEPAD_MIN_INTERVAL`]) while a pad is known, so a press goes out within
///   one interval and the Start hold has a steady clock.
/// - At [`GAMEPAD_DISCOVERY_INTERVAL`] otherwise, to notice a pad being connected.
pub fn gamepad_poll_interval(
    input_open: bool,
    window_key: bool,
    pads_known: bool,
) -> Option<Duration> {
    if !(input_open && window_key) {
        return None;
    }
    Some(if pads_known {
        GAMEPAD_MIN_INTERVAL
    } else {
        GAMEPAD_DISCOVERY_INTERVAL
    })
}

#[derive(Debug, Clone)]
struct Pad {
    id: u64,
    /// The host has got a state for this pad in this session, so a missing
    /// [`HeldInput::pad_state`] means its zero state (a burst zeroed and forgot it), not "never
    /// announced". Set from the record after a send, never from the attempt: a send the sink
    /// dropped or failed announces nothing.
    announced: bool,
    /// A change held back by the rate cap; the newest wins.
    pending: Option<PadState>,
    last_sent_at: Option<Instant>,
    waiting_for_neutral: bool,
    start_held_since: Option<Instant>,
    summoned: bool,
    /// The pad moved to a new number (amendment 80): its state goes out under that number even
    /// if the host's record already shows the same state there, until a send is recorded. The
    /// record can be stale for the new number when the rest sent for it was dropped (gate
    /// closed), so it is not trusted to say the host already has this pad's state.
    renumbered: bool,
}

impl Pad {
    fn new(id: u64) -> Self {
        Pad {
            id,
            announced: false,
            pending: None,
            last_sent_at: None,
            waiting_for_neutral: true,
            start_held_since: None,
            summoned: false,
            renumbered: false,
        }
    }

    /// The host's copy was zeroed (or is about to be: the window lost key status). Hold the pad
    /// until it has been seen at rest.
    fn zeroed(&mut self) {
        self.pending = None;
        self.waiting_for_neutral = true;
    }
}

fn zero_state() -> PadState {
    (
        vec![0.0; STANDARD_GAMEPAD_BUTTONS],
        vec![0.0; STANDARD_GAMEPAD_AXES],
    )
}

fn is_neutral((buttons, axes): &PadState) -> bool {
    buttons.iter().all(|v| *v <= NEUTRAL_BUTTON_MAX)
        && axes.iter().all(|v| v.abs() < NEUTRAL_AXIS_MAX)
}

fn is_zero((buttons, axes): &PadState) -> bool {
    buttons.iter().chain(axes).all(|v| *v == 0.0)
}

/// Every game-input rule, between a shell's raw events and the wire. See the module docs for the
/// rules and why each was chosen. Not thread-safe: a shell owns one on its UI thread.
///
/// It holds no record of what the host holds ([`HeldInput`] is the one record, behind the target)
/// and no notion of "playing" of its own ([`InputFlow`] is core's, read through the target).
pub struct InputRouter<T: InputTarget> {
    target: T,
    mode: EngageMode,
    geometry: VideoGeometry,
    window_key: bool,
    /// Core's gate as [`InputRouter::sync`] last read it.
    flow: InputFlow,
    /// The session whose start has had its one automatic capture.
    auto_captured: Option<Uuid>,
    caps_lock: Option<bool>,
    pads: [Option<Pad>; MAX_GAMEPADS],
    /// The shell's menu (the HUD) has the pads: nothing of theirs reaches the host but the Start
    /// hold, which still toggles the menu ([`InputRouter::set_pads_to_ui`]).
    pads_to_ui: bool,
}

impl<T: InputTarget> InputRouter<T> {
    /// A router for a shell that engages with `mode`. The window starts not key; the shell
    /// reports it, and calls [`InputRouter::sync`] whenever core's state may have moved.
    pub fn new(target: T, mode: EngageMode) -> Self {
        InputRouter {
            target,
            mode,
            geometry: VideoGeometry::default(),
            window_key: false,
            flow: InputFlow::default(),
            auto_captured: None,
            caps_lock: None,
            pads: Default::default(),
            pads_to_ui: false,
        }
    }

    /// Give the pads to the shell's menu (the HUD, summoned while released), or back to the game.
    /// Giving them: every pad the host holds off rest is sent at rest, and nothing more is
    /// forwarded but the Start hold's summon. Taking them back: each pad waits for rest first, so
    /// the press that closed the menu does not reach the game. The session going away gives them
    /// back on its own ([`InputRouter::sync`]).
    pub fn set_pads_to_ui(&mut self, on: bool) -> Routed {
        if on == self.pads_to_ui {
            return Routed::pass();
        }
        self.pads_to_ui = on;
        let mut routed = Routed::pass();
        if on {
            for slot in 0..MAX_GAMEPADS {
                if self.pads[slot].is_none() {
                    continue;
                }
                let off_rest = self.target.with_held(|held| {
                    held.pad_state(slot as u32)
                        .is_some_and(|state| *state != zero_state())
                });
                if off_rest {
                    let (buttons, axes) = zero_state();
                    routed.merge(self.send(InputEvent::Gamepad {
                        index: slot as u32,
                        buttons,
                        axes,
                    }));
                }
            }
        }
        self.zero_pads();
        routed
    }

    /// Whether the shell's menu has the pads now.
    pub fn pads_to_ui(&self) -> bool {
        self.pads_to_ui
    }

    pub fn target(&self) -> &T {
        &self.target
    }

    pub fn capture_state(&self) -> CaptureState {
        self.target.capture_state()
    }

    /// Where the picture is, for absolute positions, and the backing scale for relative motion.
    pub fn set_geometry(&mut self, geometry: VideoGeometry) {
        self.geometry = geometry;
    }

    pub fn geometry(&self) -> VideoGeometry {
        self.geometry
    }

    /// The index pad `id` is forwarded as, if it has one.
    pub fn gamepad_index(&self, id: u64) -> Option<u32> {
        self.pads
            .iter()
            .position(|pad| pad.as_ref().is_some_and(|pad| pad.id == id))
            .map(|slot| slot as u32)
    }

    /// How often the shell should poll its pads now, or `None` for not at all:
    /// [`gamepad_poll_interval`] over core's gate, the window, and the pads known.
    pub fn poll_interval(&self) -> Option<Duration> {
        let flow = self.target.flow();
        gamepad_poll_interval(
            flow.open && flow.session.is_some(),
            self.window_key,
            self.pads.iter().any(Option::is_some),
        )
    }

    /// The player asked to capture (a primary click on the picture). Ignored unless the window is
    /// key; the policy ignores it outside playback.
    pub fn engage(&mut self) -> Routed {
        if !self.window_key {
            return Routed::pass();
        }
        let outcome = self.target.capture(CaptureEvent::Engage {
            pointer_lock: self.mode.pointer_lock,
            keyboard_lock: self.mode.keyboard_lock,
        });
        self.after_capture(outcome, Disposition::PassToUi)
    }

    /// The deliberate release from somewhere other than the chord (a capture button, a menu).
    pub fn release(&mut self) -> Routed {
        let outcome = self.target.capture(CaptureEvent::DeliberateRelease);
        self.after_capture(outcome, Disposition::Swallow)
    }

    /// The platform took the pointer lock away on its own (a browser handling Escape, a
    /// compositor breaking a constraint). Releases only while pointer-locked, releasing held
    /// inputs and zeroing pads through the policy.
    pub fn pointer_lock_lost(&mut self) -> Routed {
        let outcome = self.target.capture(CaptureEvent::PointerLockLost);
        self.after_capture(outcome, Disposition::PassToUi)
    }

    /// Summon the HUD from somewhere other than a key or a pad (tvOS Play/Pause, a menu): the
    /// same bookkeeping as ⌃⌥⇧Q and the Start hold, so pads are zeroed on the host and held back
    /// until seen at rest.
    pub fn summon_hud(&mut self) -> Routed {
        let outcome = self.target.capture(CaptureEvent::SummonHud);
        self.after_capture(outcome, Disposition::Swallow)
    }

    /// The window became key, or stopped being key. Losing it releases capture and everything
    /// held; regaining it does not recapture, and pads resume only once seen at rest.
    pub fn set_window_key(&mut self, key: bool) -> Routed {
        if key == self.window_key {
            return Routed::pass();
        }
        self.window_key = key;
        if key {
            return Routed::pass();
        }
        let outcome = self.target.capture(CaptureEvent::FocusLost);
        self.after_capture(outcome, Disposition::PassToUi)
    }

    /// Read core's gate ([`InputTarget::flow`]) and act on what changed since the last read. Call
    /// whenever core's state may have moved (every published state); [`InputRouter::gamepads`]
    /// calls it too.
    ///
    /// - **Auto-capture, at most once per session.** While the gate is open for a session that
    ///   has not auto-captured, a sync with the window key engages capture. The session's one
    ///   automatic capture is spent the first time an engage takes effect in it (capture then
    ///   forwards); an engage the policy turned away (the gate closed between the read and the
    ///   engage) leaves it for the next sync with the gate open. A sync with the gate open and the
    ///   window not key spends it without capturing, so focusing the window later does not
    ///   capture. Once spent, never again for that session: not after a reattach (the gate
    ///   closing and reopening), and so never after the player released it. A new session id may
    ///   auto-capture again.
    /// - **Pads wait for rest** whenever the host's copy of them was zeroed behind the router's
    ///   back: a release burst ran ([`InputFlow::releases`] moved), or the gate closed.
    /// - **A new session forgets the pads**: its host has never seen them, so each is announced
    ///   again from rest.
    pub fn sync(&mut self) -> Routed {
        let flow = self.target.flow();
        let before = std::mem::replace(&mut self.flow, flow);
        if flow.session != before.session || (before.open && !flow.open) {
            self.pads_to_ui = false;
        }
        if flow.session != before.session {
            self.pads = Default::default();
        } else if flow.releases != before.releases || (before.open && !flow.open) {
            self.zero_pads();
        }
        let Some(session) = flow.session.filter(|_| flow.open) else {
            return Routed::pass();
        };
        if self.auto_captured == Some(session) {
            return Routed::pass();
        }
        if !self.window_key {
            // Spent while in the background, by design: focusing the window later does not
            // capture.
            self.auto_captured = Some(session);
            return Routed::pass();
        }
        let routed = self.engage();
        // Otherwise spent only once capture actually engaged: an engage the policy turned away
        // (the gate closed between the read above and the engage) leaves the session's one
        // automatic capture for when the gate reopens.
        if self.target.capture_state().forwards_keyboard_and_mouse() {
            self.auto_captured = Some(session);
        }
        routed
    }

    /// Route one raw keyboard or mouse event.
    pub fn handle(&mut self, raw: RawInput) -> Routed {
        let state = self.target.capture_state();
        // Nothing is forwarded while the window is not key, whatever the capture state says. A
        // release whose press the host holds, while input can flow, is the exception (see
        // `release_if_held`).
        let captured = self.window_key && state.forwards_keyboard_and_mouse();
        match raw {
            RawInput::Key {
                platform,
                keycode,
                pressed,
                repeat,
                flags,
            } => self.key(platform, keycode, pressed, repeat, flags, captured),
            RawInput::ModifierKey {
                platform,
                keycode,
                flags,
            } => {
                if let Some(on) = keymap::caps_lock_change(platform, keycode, flags) {
                    let changed = self.caps_lock != Some(on);
                    self.caps_lock = Some(on);
                    if !captured {
                        return Routed::pass();
                    }
                    let mut routed = Routed::swallow();
                    if changed {
                        for pressed in [true, false] {
                            routed.merge(self.send(InputEvent::Key {
                                code: KEY_CAPSLOCK,
                                pressed,
                            }));
                        }
                    }
                    return routed;
                }
                match keymap::modifier_down(platform, keycode, flags) {
                    Some(down) => self.key(platform, keycode, down, false, flags, captured),
                    None if captured => Routed::swallow(),
                    None => Routed::pass(),
                }
            }
            RawInput::PointerDelta { dx, dy } => match state {
                _ if !captured => Routed::pass(),
                CaptureState::PointerLocked => {
                    // Points times stream pixels per point (the aspect-fit ratio, #335).
                    let scale = self.geometry.pixels_per_point();
                    let (dx, dy) = (dx * scale, dy * scale);
                    if !(dx.is_finite() && dy.is_finite()) || (dx == 0.0 && dy == 0.0) {
                        return Routed::swallow();
                    }
                    self.send(InputEvent::MouseMoveRelative {
                        dx,
                        dy,
                        seq: None,
                        tc: None,
                    })
                }
                CaptureState::Captured | CaptureState::Released => Routed::swallow(),
            },
            RawInput::PointerPosition { x, y } => match state {
                _ if !captured => Routed::pass(),
                CaptureState::Captured => match self.geometry.normalize(x, y) {
                    Some((x, y)) => self.send(InputEvent::MouseMoveAbsolute { x, y }),
                    None => Routed::swallow(),
                },
                CaptureState::PointerLocked | CaptureState::Released => Routed::swallow(),
            },
            RawInput::Button {
                platform,
                button,
                pressed,
            } => {
                let code = keymap::button_code(platform, button);
                match (pressed, code) {
                    (false, Some(code)) => {
                        let release = InputEvent::MouseButton {
                            button: code,
                            pressed: false,
                        };
                        // Not held: the press went to the UI (the engaging click), so does this.
                        self.release_if_held(release).unwrap_or_else(Routed::pass)
                    }
                    (true, Some(code)) if captured => self.send(InputEvent::MouseButton {
                        button: code,
                        pressed: true,
                    }),
                    _ => self.unsent(captured),
                }
            }
            RawInput::Scroll {
                platform,
                dx,
                dy,
                precise,
            } => {
                if !captured {
                    return Routed::pass();
                }
                let dx = keymap::scroll_units(platform, dx, precise);
                let dy = keymap::scroll_units(platform, dy, precise);
                if !(dx.is_finite() && dy.is_finite()) || (dx == 0.0 && dy == 0.0) {
                    return Routed::swallow();
                }
                self.send(InputEvent::Scroll { dx, dy })
            }
        }
    }

    fn key(
        &mut self,
        platform: InputPlatform,
        keycode: u32,
        pressed: bool,
        repeat: bool,
        flags: u64,
        captured: bool,
    ) -> Routed {
        let code = keymap::evdev_from_keycode(platform, keycode);
        if !pressed {
            let release = code.map(|code| InputEvent::Key {
                code,
                pressed: false,
            });
            return match release {
                // Held on the host: sent. Not held: its press went to the UI, so does this.
                Some(release) => self.release_if_held(release).unwrap_or_else(Routed::pass),
                None => self.unsent(captured),
            };
        }
        if !captured {
            return Routed::pass();
        }
        let modifiers = keymap::modifiers(platform, flags);
        if keymap::is_client_shortcut(platform, keycode, modifiers) {
            return Routed::pass();
        }
        let Some(code) = code else {
            return Routed::swallow();
        };
        if repeat {
            return Routed::swallow();
        }
        if modifiers.control && modifiers.alt && modifiers.shift && !modifiers.meta {
            let chord = match code {
                KEY_Z => Some(CaptureEvent::DeliberateRelease),
                KEY_Q => Some(CaptureEvent::SummonHud),
                _ => None,
            };
            if let Some(event) = chord {
                let outcome = self.target.capture(event);
                return self.after_capture(outcome, Disposition::Swallow);
            }
        }
        if code == KEY_ESC {
            let outcome = self.target.capture(CaptureEvent::Escape);
            if outcome.consumed {
                return self.after_capture(outcome, Disposition::Swallow);
            }
        }
        self.send(InputEvent::Key {
            code,
            pressed: true,
        })
    }

    /// A key-up or button-up is sent if and only if input can flow and the host holds its press,
    /// whatever the capture state or the window: [`HeldInput`] says so, not a copy kept here.
    /// `None` when the release is not the game's: the host does not hold the press, or core's
    /// gate is closed. With the gate closed the sink would drop the release and never record it,
    /// so swallowing it would keep the key-up from the local UI for as long as the record keeps
    /// the press (a refused exit burst keeps it until a reattach can release it). The record is
    /// left as it is for that reattach.
    fn release_if_held(&mut self, release: InputEvent) -> Option<Routed> {
        if !self.target.flow().open {
            return None;
        }
        let held = self
            .target
            .with_held(|held| held.releases_a_held_press(&release));
        held.then(|| self.send(release))
    }

    /// An event that is not sent: swallowed while captured (it is the game's, just unmappable),
    /// the UI's otherwise.
    fn unsent(&self, captured: bool) -> Routed {
        if captured {
            Routed::swallow()
        } else {
            Routed::pass()
        }
    }

    /// Feed the state of every connected pad (a pad missing from `pads` has been unplugged).
    /// Call at [`InputRouter::poll_interval`], or on every change; `now` drives the rate cap and
    /// the Start hold.
    pub fn gamepads(&mut self, now: Instant, pads: &[GamepadSnapshot]) -> Routed {
        let mut routed = self.sync();
        routed.merge(self.rest_undriven_numbers());
        routed.merge(self.renumber_after_unplug(pads));

        let mut summon = false;
        for snapshot in pads {
            let Some(slot) = self.slot_for(snapshot.id) else {
                continue;
            };
            if !self.window_key {
                continue;
            }
            let state = snapshot.wire_state();
            let on_host = self
                .target
                .with_held(|held| held.pad_state(slot as u32).cloned());
            let Some(pad) = self.pads[slot].as_mut() else {
                continue;
            };
            if slot == 0 {
                if state.0[GamepadButton::Start as usize] > 0.5 {
                    let since = *pad.start_held_since.get_or_insert(now);
                    if !pad.summoned && now.duration_since(since) >= MENU_HOLD {
                        pad.summoned = true;
                        summon = true;
                    }
                } else {
                    pad.start_held_since = None;
                    pad.summoned = false;
                }
            }
            if self.pads_to_ui {
                // The menu has them: the Start hold above is all that counts here.
                pad.pending = None;
                continue;
            }
            if pad.waiting_for_neutral {
                if !is_neutral(&state) {
                    pad.pending = None;
                    continue;
                }
                pad.waiting_for_neutral = false;
            }
            // What the host has for this pad: the record's, or (announced and since zeroed and
            // forgotten by a burst) the zero state. A pad never announced sends its first state,
            // rest included.
            let on_host = on_host.or_else(|| pad.announced.then(zero_state));
            pad.pending = (pad.renumbered || on_host.as_ref() != Some(&state)).then_some(state);
        }
        routed.merge(self.flush(now));

        if summon {
            routed.merge(self.summon_hud());
        }
        routed
    }

    /// Send any pad change the rate cap held back, once its interval is over. A shell that feeds
    /// [`InputRouter::gamepads`] at a steady rate need not call this; one driven by change
    /// handlers must.
    pub fn tick(&mut self, now: Instant) -> Routed {
        if !self.window_key {
            return Routed::pass();
        }
        self.flush(now)
    }

    fn flush(&mut self, now: Instant) -> Routed {
        let mut routed = Routed::pass();
        for slot in 0..MAX_GAMEPADS {
            let Some(pad) = self.pads[slot].as_mut() else {
                continue;
            };
            let due = pad
                .last_sent_at
                .is_none_or(|at| now.duration_since(at) >= GAMEPAD_MIN_INTERVAL);
            if !due {
                continue;
            }
            let Some(state) = pad.pending.take() else {
                continue;
            };
            pad.last_sent_at = Some(now);
            let send = self.send(InputEvent::Gamepad {
                index: slot as u32,
                buttons: state.0.clone(),
                axes: state.1.clone(),
            });
            let sent = send.error.is_none() && self.target.flow().open;
            routed.merge(send);
            // Announced only if the host got it: a send the sink dropped (gate closed) or failed
            // leaves the pad unannounced and its resting first state is still sent later. The
            // record alone does not say so: it may hold the same state from the controller that
            // had this number before.
            let on_host = sent
                && self
                    .target
                    .with_held(|held| held.pad_state(slot as u32) == Some(&state));
            if let Some(pad) = self.pads[slot].as_mut() {
                pad.announced |= on_host;
                pad.renumbered &= !on_host;
            }
        }
        routed
    }

    /// Send again the rest the host never got: a number it holds off rest while no controller's
    /// state goes out under it (none has the number, or its pad waits for rest, or the menu or
    /// another window has the pads). The rest was sent when the number lost its state, and the
    /// engine refused it or core's gate was closed; nothing else would lift it.
    fn rest_undriven_numbers(&mut self) -> Routed {
        let mut routed = Routed::pass();
        let forwarding = self.window_key && !self.pads_to_ui;
        for slot in 0..MAX_GAMEPADS {
            let driven = forwarding
                && self.pads[slot]
                    .as_ref()
                    .is_some_and(|pad| !pad.waiting_for_neutral);
            if !driven {
                routed.merge(self.rest_if_held(slot));
            }
        }
        routed
    }

    /// Send number `slot`'s all-rest state, if and only if the host holds the number off rest.
    fn rest_if_held(&mut self, slot: usize) -> Routed {
        let off_rest = self
            .target
            .with_held(|held| held.pad_state(slot as u32).is_some_and(|s| !is_zero(s)));
        if !off_rest {
            return Routed::pass();
        }
        self.send(InputEvent::gamepad_zero_state(slot as u32))
    }

    /// Drop the pads missing from `pads` and keep the numbers dense (amendment 80): every number
    /// from the first one freed upwards rests on the host, if the host holds it off rest, and
    /// each pad above a freed number moves down and is announced again under its new number.
    fn renumber_after_unplug(&mut self, pads: &[GamepadSnapshot]) -> Routed {
        let mut routed = Routed::pass();
        let connected = |pad: &Pad| pads.iter().any(|snapshot| snapshot.id == pad.id);
        let Some(first_freed) = self
            .pads
            .iter()
            .position(|pad| pad.as_ref().is_some_and(|pad| !connected(pad)))
        else {
            return routed;
        };
        for slot in first_freed..MAX_GAMEPADS {
            routed.merge(self.rest_if_held(slot));
        }
        let staying: Vec<Pad> = self.pads[first_freed..]
            .iter_mut()
            .filter_map(Option::take)
            .filter(|pad| connected(pad))
            .collect();
        for (offset, mut pad) in staying.into_iter().enumerate() {
            let slot = first_freed + offset;
            // A new number to the host: the pad's current state is sent again under it, rest
            // included, without waiting out the rate cap.
            pad.announced = false;
            pad.pending = None;
            pad.last_sent_at = None;
            pad.renumbered = true;
            if slot == 0 {
                // Only pad 0's Start summons the HUD. A pad moving into 0 with Start already held
                // must release it first: that hold began on another number.
                pad.start_held_since = None;
                pad.summoned = true;
            }
            self.pads[slot] = Some(pad);
        }
        routed
    }

    /// The slot pad `id` holds, or the lowest free one for a new pad; `None` when all are taken.
    fn slot_for(&mut self, id: u64) -> Option<usize> {
        if let Some(slot) = self.gamepad_index(id) {
            return Some(slot as usize);
        }
        let slot = self.pads.iter().position(Option::is_none)?;
        self.pads[slot] = Some(Pad::new(id));
        Some(slot)
    }

    fn zero_pads(&mut self) {
        for pad in self.pads.iter_mut().flatten() {
            pad.zeroed();
        }
    }

    fn after_capture(&mut self, outcome: CaptureOutcome, disposition: Disposition) -> Routed {
        if outcome.release_held {
            // The target released keys and buttons in its own record; the pads must also wait
            // for rest before they are forwarded again. This also drops a change the rate cap
            // was holding back: without it, a pad state newer than the last one sent but older
            // than the summon or release would go out on the next `tick` after the burst zeroed
            // the pad (`a_summon_drops_a_rate_capped_pad_change_instead_of_sending_it_after`).
            self.zero_pads();
        }
        Routed {
            disposition,
            capture: Some(outcome),
            error: None,
        }
    }

    fn send(&mut self, event: InputEvent) -> Routed {
        Routed {
            disposition: Disposition::Swallow,
            capture: None,
            error: self.target.send(&event).err(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DESKTOP: CaptureEvent = CaptureEvent::Engage {
        pointer_lock: true,
        keyboard_lock: true,
    };
    const BROWSER_LIKE: CaptureEvent = CaptureEvent::Engage {
        pointer_lock: true,
        keyboard_lock: false,
    };

    fn engaged(event: CaptureEvent) -> CapturePolicy {
        let mut policy = CapturePolicy::new();
        policy.handle(event, true);
        policy
    }

    #[test]
    fn capture_starts_released() {
        assert_eq!(CapturePolicy::new().state(), CaptureState::Released);
        assert!(!CaptureState::Released.forwards_keyboard_and_mouse());
    }

    #[test]
    fn engage_locks_the_pointer_when_the_shell_can() {
        let mut policy = CapturePolicy::new();
        let outcome = policy.handle(DESKTOP, true);
        assert_eq!(outcome.state, CaptureState::PointerLocked);
        assert!(outcome.state.forwards_keyboard_and_mouse());
        assert!(!outcome.release_held && !outcome.consumed && !outcome.open_hud);
    }

    #[test]
    fn engage_without_pointer_lock_still_captures() {
        let mut policy = CapturePolicy::new();
        let outcome = policy.handle(
            CaptureEvent::Engage {
                pointer_lock: false,
                keyboard_lock: true,
            },
            true,
        );
        assert_eq!(outcome.state, CaptureState::Captured);
        assert!(outcome.state.forwards_keyboard_and_mouse());
    }

    #[test]
    fn engage_outside_playback_is_ignored() {
        let mut policy = CapturePolicy::new();
        assert_eq!(policy.handle(DESKTOP, false).state, CaptureState::Released);
    }

    #[test]
    fn engage_while_captured_is_idempotent() {
        let mut policy = engaged(DESKTOP);
        let outcome = policy.handle(DESKTOP, true);
        assert_eq!(outcome.state, CaptureState::PointerLocked);
        assert!(!outcome.release_held);
    }

    #[test]
    fn escape_releases_without_keyboard_lock() {
        let mut policy = engaged(BROWSER_LIKE);
        let outcome = policy.handle(CaptureEvent::Escape, true);
        assert_eq!(outcome.state, CaptureState::Released);
        assert!(
            outcome.consumed,
            "the releasing Escape must not reach the game"
        );
        assert!(outcome.release_held);
    }

    #[test]
    fn escape_belongs_to_the_game_with_keyboard_lock() {
        // Owner, 2026-09-07: on the desktop client Escape goes to the game; ⌃⌥⇧Z releases.
        let mut policy = engaged(DESKTOP);
        let outcome = policy.handle(CaptureEvent::Escape, true);
        assert_eq!(outcome.state, CaptureState::PointerLocked);
        assert!(!outcome.consumed, "Escape must be forwarded to the game");
        assert!(!outcome.release_held);
    }

    #[test]
    fn escape_while_released_does_nothing() {
        let mut policy = CapturePolicy::new();
        let outcome = policy.handle(CaptureEvent::Escape, true);
        assert_eq!(outcome.state, CaptureState::Released);
        assert!(!outcome.consumed && !outcome.release_held);
    }

    #[test]
    fn the_deliberate_release_chord_releases_and_is_consumed() {
        let mut policy = engaged(DESKTOP);
        let outcome = policy.handle(CaptureEvent::DeliberateRelease, true);
        assert_eq!(outcome.state, CaptureState::Released);
        assert!(outcome.consumed, "the host never sees the chord");
        assert!(outcome.release_held);
        assert!(!outcome.open_hud);
    }

    #[test]
    fn the_release_chord_while_released_changes_nothing() {
        let mut policy = CapturePolicy::new();
        let outcome = policy.handle(CaptureEvent::DeliberateRelease, true);
        assert_eq!(outcome.state, CaptureState::Released);
        assert!(!outcome.release_held);
    }

    #[test]
    fn focus_loss_releases_capture_and_everything_held() {
        let mut policy = engaged(DESKTOP);
        let outcome = policy.handle(CaptureEvent::FocusLost, true);
        assert_eq!(outcome.state, CaptureState::Released);
        assert!(outcome.release_held);
        assert!(!outcome.consumed && !outcome.open_hud);
    }

    #[test]
    fn focus_loss_while_released_still_releases_pads() {
        // Pads are forwarded while released, so a released capture can still have a held trigger.
        let mut policy = CapturePolicy::new();
        assert!(policy.handle(CaptureEvent::FocusLost, true).release_held);
    }

    #[test]
    fn hud_summon_releases_capture_and_opens_the_hud() {
        let mut policy = engaged(DESKTOP);
        let outcome = policy.handle(CaptureEvent::SummonHud, true);
        assert_eq!(outcome.state, CaptureState::Released);
        assert!(outcome.open_hud);
        assert!(outcome.consumed);
        assert!(outcome.release_held);
    }

    #[test]
    fn hud_summon_while_released_still_opens_the_hud() {
        let mut policy = CapturePolicy::new();
        let outcome = policy.handle(CaptureEvent::SummonHud, true);
        assert!(outcome.open_hud);
        assert_eq!(outcome.state, CaptureState::Released);
    }

    #[test]
    fn losing_the_pointer_lock_releases_capture() {
        let mut policy = engaged(DESKTOP);
        let outcome = policy.handle(CaptureEvent::PointerLockLost, true);
        assert_eq!(outcome.state, CaptureState::Released);
        assert!(outcome.release_held);
    }

    #[test]
    fn losing_a_pointer_lock_that_was_never_held_changes_nothing() {
        let mut policy = engaged(CaptureEvent::Engage {
            pointer_lock: false,
            keyboard_lock: true,
        });
        let outcome = policy.handle(CaptureEvent::PointerLockLost, true);
        assert_eq!(outcome.state, CaptureState::Captured);
        assert!(!outcome.release_held);
    }

    #[test]
    fn re_engaging_after_a_release_captures_again() {
        // #214: a click on the video recaptures after the chord released it.
        let mut policy = engaged(DESKTOP);
        policy.handle(CaptureEvent::DeliberateRelease, true);
        assert_eq!(
            policy.handle(DESKTOP, true).state,
            CaptureState::PointerLocked
        );
    }

    #[test]
    fn the_end_of_playback_closes_the_gate() {
        let mut policy = engaged(DESKTOP);
        policy.end_playback();
        assert_eq!(policy.state(), CaptureState::Released);
    }

    #[test]
    fn the_legacy_bit_sets_the_state_directly() {
        let mut policy = CapturePolicy::new();
        policy.set_active(true);
        assert_eq!(policy.state(), CaptureState::Captured);
        policy.set_active(false);
        assert_eq!(policy.state(), CaptureState::Released);
    }
}

/// The router's rules, one test per rule. `disagreement_*` tests pin the cases where the old
/// shells did different things, and say which behaviour won.
#[cfg(test)]
mod router_tests {
    use std::cell::{Cell, RefCell};

    use super::*;
    use crate::input::{
        browser_gamepads, GamepadButton, GamepadSnapshot, InputEvent, InputPlatform, RawInput,
        VideoGeometry, BTN_LEFT, BTN_TASK, STANDARD_GAMEPAD_AXES, STANDARD_GAMEPAD_BUTTONS,
    };
    use crate::keymap::{
        MACOS_FLAG_CAPS_LOCK, MACOS_FLAG_COMMAND, MACOS_FLAG_CONTROL, MACOS_FLAG_OPTION,
        MACOS_FLAG_SHIFT,
    };

    /// `InputSink` without an engine: its gates (core's flow; capture for keyboard and mouse,
    /// except the release of a held press), the real [`HeldInput`] record, and its release burst,
    /// which can be made to fail. Counts bursts.
    #[derive(Default)]
    struct Recorder {
        policy: RefCell<CapturePolicy>,
        held: RefCell<HeldInput>,
        flow: Cell<InputFlow>,
        sent: RefCell<Vec<InputEvent>>,
        bursts: Cell<u32>,
        /// The engine refuses every send.
        failing: Cell<bool>,
        /// Core's gate closes just before the next engage is applied: playback ended between the
        /// router reading the flow and its engage arriving.
        close_gate_on_engage: Cell<bool>,
    }

    impl Recorder {
        fn playing(&self) -> bool {
            self.flow.get().open
        }

        fn transmit(&self, event: &InputEvent) -> Result<(), String> {
            if self.failing.get() {
                return Err("refused".into());
            }
            self.sent.borrow_mut().push(event.clone());
            Ok(())
        }

        /// Core's gate moving (`Player::refresh_playing`): closing it ends capture.
        fn set_flow(&self, open: bool, session: Option<Uuid>) {
            let mut flow = self.flow.get();
            flow.open = open;
            flow.session = session;
            self.flow.set(flow);
            if !open {
                self.policy.borrow_mut().end_playback();
            }
        }

        /// `InputSink::release_locked`: entries are forgotten only once their release is sent.
        fn burst(&self) {
            let mut held = self.held.borrow_mut();
            if held.is_empty() {
                return;
            }
            let mut flow = self.flow.get();
            flow.releases += 1;
            self.flow.set(flow);
            for event in held.release_burst() {
                if self.transmit(&event).is_err() {
                    return;
                }
                held.forget(&event);
            }
        }

        /// An exit from playback as core runs it: the release burst, then the gate closes.
        fn exit_playback(&self) {
            self.burst();
            self.set_flow(false, self.flow.get().session);
        }
    }

    impl InputTarget for Recorder {
        fn send(&self, event: &InputEvent) -> Result<(), String> {
            if !self.playing() {
                return Ok(());
            }
            let pad = matches!(event, InputEvent::Gamepad { .. });
            let captured = self.policy.borrow().state().forwards_keyboard_and_mouse();
            if !(pad || captured || self.held.borrow().releases_a_held_press(event)) {
                return Ok(());
            }
            // `InputSink::send`: recorded only once it is on the wire.
            self.transmit(event)?;
            self.held.borrow_mut().observe(event);
            Ok(())
        }

        fn capture(&self, event: CaptureEvent) -> CaptureOutcome {
            if matches!(event, CaptureEvent::Engage { .. }) && self.close_gate_on_engage.take() {
                self.set_flow(false, self.flow.get().session);
            }
            let outcome = self.policy.borrow_mut().handle(event, self.playing());
            if outcome.release_held && self.playing() {
                self.bursts.set(self.bursts.get() + 1);
                self.burst();
            }
            outcome
        }

        fn capture_state(&self) -> CaptureState {
            self.policy.borrow().state()
        }

        fn flow(&self) -> InputFlow {
            self.flow.get()
        }

        fn with_held<R>(&self, read: impl FnOnce(&HeldInput) -> R) -> R {
            read(&self.held.borrow())
        }
    }

    const SESSION: Uuid = Uuid::from_u128(1);
    const NEXT_SESSION: Uuid = Uuid::from_u128(2);

    const MAC: InputPlatform = InputPlatform::Macos;
    const VK_A: u32 = 0x00;
    const VK_W: u32 = 0x0D;
    const VK_Z: u32 = 0x06;
    const VK_Q: u32 = 0x0C;
    const VK_ESCAPE: u32 = 0x35;
    const VK_LEFT_SHIFT: u32 = 0x38;
    const VK_RIGHT_SHIFT: u32 = 0x3C;
    const VK_CAPS: u32 = 0x39;
    const VK_F_KEY: u32 = 0x3F;
    const CHORD: u64 = MACOS_FLAG_CONTROL | MACOS_FLAG_OPTION | MACOS_FLAG_SHIFT;

    type Router = InputRouter<Recorder>;

    /// Playing, window key, not captured: the session's automatic capture was spent while the
    /// window was in the background.
    fn released_with(mode: EngageMode) -> Router {
        let recorder = Recorder::default();
        recorder.set_flow(true, Some(SESSION));
        let mut router = InputRouter::new(recorder, mode);
        router.sync();
        router.set_window_key(true);
        assert_eq!(router.capture_state(), CaptureState::Released);
        router
    }

    fn released() -> Router {
        released_with(EngageMode::DESKTOP)
    }

    fn captured() -> Router {
        let mut router = released();
        router.engage();
        assert_eq!(router.capture_state(), CaptureState::PointerLocked);
        router
    }

    fn drain(router: &Router) -> Vec<InputEvent> {
        std::mem::take(&mut *router.target().sent.borrow_mut())
    }

    fn key(keycode: u32, pressed: bool, flags: u64) -> RawInput {
        RawInput::Key {
            platform: MAC,
            keycode,
            pressed,
            repeat: false,
            flags,
        }
    }

    fn evdev(code: u32, pressed: bool) -> InputEvent {
        InputEvent::Key { code, pressed }
    }

    fn mm(dx: f64, dy: f64) -> InputEvent {
        InputEvent::MouseMoveRelative {
            dx,
            dy,
            seq: None,
            tc: None,
        }
    }

    fn geometry(stream: Option<(u32, u32)>) -> VideoGeometry {
        // A 1000x500 point box at (0, 40), Retina.
        VideoGeometry {
            x: 0.0,
            y: 40.0,
            width: 1000.0,
            height: 500.0,
            stream,
            backing_scale: 2.0,
        }
    }

    // --- mouse ---------------------------------------------------------------------------------

    #[test]
    fn disagreement_relative_motion_while_the_pointer_is_locked_never_absolute() {
        // macOS: relative only (InputCapture.swift:242-246). Linux sent absolute.
        let mut router = captured();
        router.set_geometry(geometry(Some((1000, 500))));
        assert_eq!(
            router
                .handle(RawInput::PointerDelta { dx: 3.0, dy: -2.5 })
                .disposition,
            Disposition::Swallow
        );
        router.handle(RawInput::PointerPosition { x: 500.0, y: 300.0 });
        // A 1000x500 stream in a 1000x500-point box: one stream pixel per point.
        assert_eq!(drain(&router), vec![mm(3.0, -2.5)]);
    }

    #[test]
    fn disagreement_absolute_motion_while_captured_without_a_pointer_lock() {
        // Linux's model, kept for platforms with no pointer lock: positions, never deltas.
        let mut router = released_with(EngageMode::NO_POINTER_LOCK);
        router.engage();
        assert_eq!(router.capture_state(), CaptureState::Captured);
        router.set_geometry(geometry(Some((1000, 500))));
        router.handle(RawInput::PointerDelta { dx: 3.0, dy: 1.0 });
        router.handle(RawInput::PointerPosition { x: 250.0, y: 165.0 });
        assert_eq!(
            drain(&router),
            vec![InputEvent::MouseMoveAbsolute { x: 0.25, y: 0.25 }]
        );
    }

    #[test]
    fn released_pointer_events_go_to_the_ui() {
        let mut router = released();
        for raw in [
            RawInput::PointerDelta { dx: 3.0, dy: 1.0 },
            RawInput::PointerPosition { x: 1.0, y: 1.0 },
            RawInput::Button {
                platform: MAC,
                button: 0,
                pressed: true,
            },
            RawInput::Scroll {
                platform: MAC,
                dx: 0.0,
                dy: 3.0,
                precise: true,
            },
        ] {
            assert_eq!(router.handle(raw).disposition, Disposition::PassToUi);
        }
        assert!(drain(&router).is_empty());
    }

    #[test]
    fn relative_motion_is_scaled_by_the_aspect_fit_ratio_once_the_stream_is_known() {
        // #335's example: a 1920x1080 stream in a 1280x720-point box on a 2x display is 1.5
        // stream pixels per point (the Swift shell's `pointToStreamScale`), not the backing
        // scale's 2.0, which moved the remote cursor 33% too fast.
        let mut router = captured();
        router.set_geometry(VideoGeometry {
            x: 0.0,
            y: 0.0,
            width: 1280.0,
            height: 720.0,
            stream: Some((1920, 1080)),
            backing_scale: 2.0,
        });
        router.handle(RawInput::PointerDelta { dx: 2.0, dy: -1.0 });
        assert_eq!(drain(&router), vec![mm(3.0, -1.5)]);
        // Letterboxed: 1920x1080 in the 1000x500 box is pillarboxed to 888.9 points wide, so the
        // larger ratio (1080 / 500 = 2.16) is the one the picture is drawn at.
        router.set_geometry(geometry(Some((1920, 1080))));
        router.handle(RawInput::PointerDelta { dx: 1.0, dy: 0.5 });
        assert_eq!(drain(&router), vec![mm(2.16, 1.08)]);
        // Unknown stream: the backing scale. Fractions are kept.
        router.set_geometry(geometry(None));
        router.handle(RawInput::PointerDelta { dx: 0.25, dy: -1.0 });
        assert_eq!(drain(&router), vec![mm(0.5, -2.0)]);
    }

    #[test]
    fn relative_motion_is_unscaled_without_a_usable_backing_scale() {
        let mut router = captured();
        router.set_geometry(VideoGeometry {
            backing_scale: 0.0,
            ..geometry(None)
        });
        router.handle(RawInput::PointerDelta { dx: 1.5, dy: 1.0 });
        assert_eq!(drain(&router), vec![mm(1.5, 1.0)]);
    }

    #[test]
    fn a_zero_move_is_not_sent() {
        let mut router = captured();
        router.handle(RawInput::PointerDelta { dx: 0.0, dy: 0.0 });
        assert!(drain(&router).is_empty());
    }

    #[test]
    fn an_absolute_position_in_a_letterbox_bar_clamps_to_the_picture_edge() {
        // 1000x1000 stream in a 1000x500 box: pillarboxed, picture x 250..750.
        let mut router = released_with(EngageMode::NO_POINTER_LOCK);
        router.engage();
        router.set_geometry(geometry(Some((1000, 1000))));
        router.handle(RawInput::PointerPosition { x: 100.0, y: 40.0 });
        router.handle(RawInput::PointerPosition { x: 900.0, y: 540.0 });
        router.handle(RawInput::PointerPosition { x: 500.0, y: 290.0 });
        assert_eq!(
            drain(&router),
            vec![
                InputEvent::MouseMoveAbsolute { x: 0.0, y: 0.0 },
                InputEvent::MouseMoveAbsolute { x: 1.0, y: 1.0 },
                InputEvent::MouseMoveAbsolute { x: 0.5, y: 0.5 },
            ]
        );
    }

    #[test]
    fn disagreement_buttons_use_the_one_table_up_to_button_seven() {
        let mut router = captured();
        for (button, code) in [(0, BTN_LEFT), (7, BTN_TASK)] {
            router.handle(RawInput::Button {
                platform: MAC,
                button,
                pressed: true,
            });
            router.handle(RawInput::Button {
                platform: MAC,
                button,
                pressed: false,
            });
            assert_eq!(
                drain(&router),
                vec![
                    InputEvent::MouseButton {
                        button: code,
                        pressed: true
                    },
                    InputEvent::MouseButton {
                        button: code,
                        pressed: false
                    },
                ]
            );
        }
    }

    #[test]
    fn an_unmapped_button_is_swallowed_and_not_sent() {
        let mut router = captured();
        let routed = router.handle(RawInput::Button {
            platform: MAC,
            button: 9,
            pressed: true,
        });
        assert_eq!(routed.disposition, Disposition::Swallow);
        assert!(drain(&router).is_empty());
    }

    #[test]
    fn the_engaging_click_and_its_release_never_reach_the_game() {
        let mut router = released();
        // The press goes to the UI, whose click handler engages.
        let press = RawInput::Button {
            platform: MAC,
            button: 0,
            pressed: true,
        };
        assert_eq!(router.handle(press).disposition, Disposition::PassToUi);
        router.engage();
        let release = RawInput::Button {
            platform: MAC,
            button: 0,
            pressed: false,
        };
        assert_eq!(router.handle(release).disposition, Disposition::PassToUi);
        assert!(drain(&router).is_empty());
    }

    // --- scroll --------------------------------------------------------------------------------

    #[test]
    fn disagreement_scroll_uses_the_macos_units_not_linux_detents() {
        // The macOS units, kept: precise 1:1, a line is 40. Sign unchanged. (Linux sent 120 per
        // detent, the contract's hi-res wheel unit; a follow-up decides the macOS unit.)
        let mut router = captured();
        router.handle(RawInput::Scroll {
            platform: MAC,
            dx: 0.0,
            dy: 2.5,
            precise: true,
        });
        router.handle(RawInput::Scroll {
            platform: MAC,
            dx: -1.0,
            dy: 1.0,
            precise: false,
        });
        assert_eq!(
            drain(&router),
            vec![
                InputEvent::Scroll { dx: 0.0, dy: 2.5 },
                InputEvent::Scroll {
                    dx: -40.0,
                    dy: 40.0
                },
            ]
        );
    }

    #[test]
    fn disagreement_a_zero_scroll_is_not_sent() {
        // macOS skipped zeros; Linux sent every event.
        let mut router = captured();
        router.handle(RawInput::Scroll {
            platform: MAC,
            dx: 0.0,
            dy: 0.0,
            precise: true,
        });
        assert!(drain(&router).is_empty());
    }

    // --- keyboard ------------------------------------------------------------------------------

    #[test]
    fn keys_go_to_the_game_as_evdev_while_captured_and_to_the_ui_while_released() {
        let mut router = released();
        assert_eq!(
            router.handle(key(VK_A, true, 0)).disposition,
            Disposition::PassToUi
        );
        router.handle(key(VK_A, false, 0));
        assert!(drain(&router).is_empty());

        router.engage();
        assert_eq!(
            router.handle(key(VK_A, true, 0)).disposition,
            Disposition::Swallow
        );
        router.handle(key(VK_A, false, 0));
        assert_eq!(drain(&router), vec![evdev(30, true), evdev(30, false)]);
    }

    #[test]
    fn disagreement_auto_repeat_is_dropped() {
        // macOS dropped isARepeat; Linux forwarded every press. The host repeats.
        let mut router = captured();
        router.handle(key(VK_A, true, 0));
        let routed = router.handle(RawInput::Key {
            platform: MAC,
            keycode: VK_A,
            pressed: true,
            repeat: true,
            flags: 0,
        });
        assert_eq!(routed.disposition, Disposition::Swallow);
        assert_eq!(drain(&router), vec![evdev(30, true)]);
    }

    #[test]
    fn a_key_with_no_evdev_code_is_swallowed() {
        let mut router = captured();
        assert_eq!(
            router.handle(key(VK_F_KEY, true, 0)).disposition,
            Disposition::Swallow
        );
        assert!(drain(&router).is_empty());
    }

    #[test]
    fn modifiers_are_sent_per_side_from_the_flags() {
        let mut router = captured();
        let modifier = |keycode, flags| RawInput::ModifierKey {
            platform: MAC,
            keycode,
            flags,
        };
        router.handle(modifier(VK_LEFT_SHIFT, MACOS_FLAG_SHIFT | 0x02));
        router.handle(modifier(VK_RIGHT_SHIFT, MACOS_FLAG_SHIFT | 0x06));
        // Right shift up: the shift flag stays set (left still held); its own bit clears.
        router.handle(modifier(VK_RIGHT_SHIFT, MACOS_FLAG_SHIFT | 0x02));
        router.handle(modifier(VK_LEFT_SHIFT, 0));
        assert_eq!(
            drain(&router),
            vec![
                evdev(42, true),
                evdev(54, true),
                evdev(54, false),
                evdev(42, false)
            ]
        );
    }

    #[test]
    fn disagreement_caps_lock_sends_a_press_and_release_per_lock_change() {
        // macOS tapped KEY_CAPSLOCK on each change of the lock; Linux sent raw make/break.
        let mut router = captured();
        let caps = |flags| RawInput::ModifierKey {
            platform: MAC,
            keycode: VK_CAPS,
            flags,
        };
        router.handle(caps(MACOS_FLAG_CAPS_LOCK));
        router.handle(caps(MACOS_FLAG_CAPS_LOCK)); // no change: nothing
        router.handle(caps(0));
        assert_eq!(
            drain(&router),
            vec![
                evdev(58, true),
                evdev(58, false),
                evdev(58, true),
                evdev(58, false)
            ]
        );
    }

    #[test]
    fn disagreement_a_release_whose_press_was_not_sent_goes_to_the_ui() {
        // macOS sent every release; now only those the host saw pressed.
        let mut router = released();
        router.handle(key(VK_A, true, 0)); // pressed before capture: the UI's
        router.engage();
        assert_eq!(
            router.handle(key(VK_A, false, 0)).disposition,
            Disposition::PassToUi
        );
        assert!(drain(&router).is_empty());
    }

    // --- chords and client keys ----------------------------------------------------------------

    #[test]
    fn the_release_chord_releases_capture_and_is_not_sent() {
        let mut router = captured();
        let routed = router.handle(key(VK_Z, true, CHORD));
        assert_eq!(routed.disposition, Disposition::Swallow);
        assert_eq!(router.capture_state(), CaptureState::Released);
        assert!(routed.capture.is_some_and(|outcome| !outcome.open_hud));
        assert_eq!(router.target().bursts.get(), 1, "held input released");
        assert!(drain(&router).is_empty(), "Z never reaches the host");
        // Its release now belongs to the UI.
        assert_eq!(
            router.handle(key(VK_Z, false, CHORD)).disposition,
            Disposition::PassToUi
        );
    }

    /// Wayland's raw shapes (`InputPlatform::Linux`): evdev keys, the shell's own flags, `BTN_*`
    /// buttons and detents. The same rules: the chord releases and is not sent, a key is its own
    /// code, a button is its own code, a notch is 120. Control-Q is the game's while captured.
    #[test]
    fn linux_raw_input_takes_the_same_rules() {
        use crate::keymap::{
            linux_flags_after, LINUX_FLAG_LEFT_ALT, LINUX_FLAG_LEFT_CONTROL, LINUX_FLAG_LEFT_SHIFT,
        };
        const LINUX: InputPlatform = InputPlatform::Linux;
        let linux_key = |keycode, pressed, flags| RawInput::Key {
            platform: LINUX,
            keycode,
            pressed,
            repeat: false,
            flags,
        };
        let mut router = captured();
        router.handle(linux_key(30, true, 0));
        assert_eq!(drain(&router), vec![evdev(30, true)]);
        // Left Shift as a modifier change: down, then up, from its own bit.
        let shift = linux_flags_after(0, 42, true);
        router.handle(RawInput::ModifierKey {
            platform: LINUX,
            keycode: 42,
            flags: shift,
        });
        router.handle(RawInput::ModifierKey {
            platform: LINUX,
            keycode: 42,
            flags: linux_flags_after(shift, 42, false),
        });
        assert_eq!(drain(&router), vec![evdev(42, true), evdev(42, false)]);
        router.handle(RawInput::Button {
            platform: LINUX,
            button: 0x111,
            pressed: true,
        });
        router.handle(RawInput::Scroll {
            platform: LINUX,
            dx: 0.0,
            dy: 1.0,
            precise: false,
        });
        assert_eq!(
            drain(&router),
            vec![
                InputEvent::MouseButton {
                    button: 0x111,
                    pressed: true
                },
                InputEvent::Scroll { dx: 0.0, dy: 120.0 },
            ]
        );
        // Control-Q is the game's while captured (crouch and Q), not the app's Quit.
        assert_eq!(
            router
                .handle(linux_key(16, true, LINUX_FLAG_LEFT_CONTROL))
                .disposition,
            Disposition::Swallow
        );
        assert_eq!(drain(&router), vec![evdev(16, true)]);
        // Control-Alt-Shift-Z releases and is not sent.
        let chord = LINUX_FLAG_LEFT_CONTROL | LINUX_FLAG_LEFT_ALT | LINUX_FLAG_LEFT_SHIFT;
        let routed = router.handle(linux_key(44, true, chord));
        assert_eq!(routed.disposition, Disposition::Swallow);
        assert_eq!(router.capture_state(), CaptureState::Released);
        assert!(!drain(&router).contains(&evdev(44, true)));
    }

    #[test]
    fn disagreement_control_option_shift_q_summons_the_hud_and_does_not_end_the_session() {
        // macOS and the web open the HUD; Linux ended the session. HUD it is.
        let mut router = captured();
        let routed = router.handle(key(VK_Q, true, CHORD));
        let outcome = routed.capture.expect("a capture event");
        assert!(outcome.open_hud);
        assert_eq!(outcome.state, CaptureState::Released);
        assert!(drain(&router).is_empty());
    }

    #[test]
    fn disagreement_a_chord_needs_exactly_control_option_shift() {
        // macOS compared modifiers exactly; Linux accepted a superset.
        let mut router = captured();
        router.handle(key(VK_Z, true, CHORD | MACOS_FLAG_COMMAND));
        assert_eq!(router.capture_state(), CaptureState::PointerLocked);
        router.handle(key(VK_Z, true, MACOS_FLAG_CONTROL | MACOS_FLAG_SHIFT));
        assert_eq!(router.capture_state(), CaptureState::PointerLocked);
        assert_eq!(
            drain(&router),
            vec![evdev(44, true), evdev(44, true)],
            "both are plain Z presses"
        );
    }

    #[test]
    fn chords_are_the_ui_s_while_released() {
        let mut router = released();
        assert_eq!(
            router.handle(key(VK_Q, true, CHORD)).disposition,
            Disposition::PassToUi
        );
        assert!(router.target().bursts.get() == 0);
    }

    #[test]
    fn escape_reaches_the_game_on_a_desktop_shell() {
        let mut router = captured();
        router.handle(key(VK_ESCAPE, true, 0));
        assert_eq!(router.capture_state(), CaptureState::PointerLocked);
        assert_eq!(drain(&router), vec![evdev(1, true)]);
    }

    #[test]
    fn escape_releases_without_keyboard_lock() {
        let mut router = released_with(EngageMode {
            pointer_lock: true,
            keyboard_lock: false,
        });
        router.engage();
        assert_eq!(
            router.handle(key(VK_ESCAPE, true, 0)).disposition,
            Disposition::Swallow
        );
        assert_eq!(router.capture_state(), CaptureState::Released);
        assert!(drain(&router).is_empty());
    }

    #[test]
    fn disagreement_command_q_reaches_the_ui_even_while_captured() {
        // The macOS shell swallowed it and sent it to the game; quitting must always work.
        let mut router = captured();
        router.handle(key(0x37, true, MACOS_FLAG_COMMAND | 0x08)); // left command down
        let routed = router.handle(key(VK_Q, true, MACOS_FLAG_COMMAND | 0x08));
        assert_eq!(routed.disposition, Disposition::PassToUi);
        assert_eq!(
            router
                .handle(key(VK_Q, false, MACOS_FLAG_COMMAND))
                .disposition,
            Disposition::PassToUi
        );
        assert_eq!(drain(&router), vec![evdev(125, true)], "Q is not sent");
        assert_eq!(router.capture_state(), CaptureState::PointerLocked);
    }

    #[test]
    fn other_command_combinations_reach_the_game_while_captured() {
        let mut router = captured();
        router.handle(key(0x0D, true, MACOS_FLAG_COMMAND)); // Command-W
        assert_eq!(drain(&router), vec![evdev(17, true)]);
    }

    // --- lifecycle -----------------------------------------------------------------------------

    #[test]
    fn a_click_engages_only_while_the_window_is_key() {
        let mut router = released();
        router.set_window_key(false);
        router.engage();
        assert_eq!(router.capture_state(), CaptureState::Released);
        router.set_window_key(true);
        router.engage();
        assert_eq!(router.capture_state(), CaptureState::PointerLocked);
    }

    #[test]
    fn pointer_lock_lost_releases_pointer_locked_capture() {
        let mut router = captured();
        router.handle(key(VK_W, true, 0));
        assert_eq!(drain(&router), vec![evdev(17, true)]);

        let routed = router.pointer_lock_lost();
        assert_eq!(routed.disposition, Disposition::PassToUi);
        assert_eq!(
            routed.capture,
            Some(CaptureOutcome {
                state: CaptureState::Released,
                consumed: false,
                open_hud: false,
                release_held: true,
            })
        );
        assert_eq!(router.capture_state(), CaptureState::Released);
        assert_eq!(router.target().bursts.get(), 1);
        assert_eq!(drain(&router), vec![evdev(17, false)]);
    }

    #[test]
    fn pointer_lock_lost_when_not_locked_is_a_noop() {
        // Captured without a pointer lock: stays captured, no release burst.
        let mut router = released_with(EngageMode::NO_POINTER_LOCK);
        router.engage();
        assert_eq!(router.capture_state(), CaptureState::Captured);
        router.handle(key(VK_W, true, 0));
        assert_eq!(drain(&router), vec![evdev(17, true)]);

        let routed = router.pointer_lock_lost();
        assert_eq!(routed.disposition, Disposition::PassToUi);
        assert_eq!(
            routed.capture,
            Some(CaptureOutcome {
                state: CaptureState::Captured,
                consumed: false,
                open_hud: false,
                release_held: false,
            })
        );
        assert_eq!(router.capture_state(), CaptureState::Captured);
        assert_eq!(router.target().bursts.get(), 0);
        assert!(drain(&router).is_empty());

        // Already released: stays released, no release burst.
        let mut router = released();
        let routed = router.pointer_lock_lost();
        assert_eq!(routed.disposition, Disposition::PassToUi);
        assert_eq!(
            routed.capture,
            Some(CaptureOutcome {
                state: CaptureState::Released,
                consumed: false,
                open_hud: false,
                release_held: false,
            })
        );
        assert_eq!(router.capture_state(), CaptureState::Released);
        assert_eq!(router.target().bursts.get(), 0);
    }

    /// A router whose window is key before core's gate opens, as at a session's start.
    fn waiting_for_playback() -> Router {
        let mut router = InputRouter::new(Recorder::default(), EngageMode::DESKTOP);
        router.set_window_key(true);
        assert!(router.sync().capture.is_none(), "nothing is playing yet");
        router
    }

    #[test]
    fn capture_engages_automatically_once_per_session() {
        let mut router = waiting_for_playback();
        router.target().set_flow(true, Some(SESSION));
        let routed = router.sync();
        assert_eq!(
            routed.capture.map(|o| o.state),
            Some(CaptureState::PointerLocked)
        );
        assert!(
            router.sync().capture.is_none(),
            "a repeated read does nothing"
        );

        // A reattach: the gate closes (core ends capture) and reopens for the same session.
        router.target().set_flow(false, Some(SESSION));
        router.sync();
        router.target().set_flow(true, Some(SESSION));
        assert!(router.sync().capture.is_none());
        assert_eq!(
            router.capture_state(),
            CaptureState::Released,
            "a reattach does not lock the pointer again"
        );

        // A new session may capture again.
        router.target().set_flow(true, Some(NEXT_SESSION));
        router.sync();
        assert_eq!(router.capture_state(), CaptureState::PointerLocked);
    }

    #[test]
    fn a_capture_the_player_released_is_not_re_engaged_by_a_reattach() {
        let mut router = waiting_for_playback();
        router.target().set_flow(true, Some(SESSION));
        router.sync();
        router.handle(key(VK_Z, true, CHORD));
        assert_eq!(router.capture_state(), CaptureState::Released);
        for open in [true, false, true] {
            router.target().set_flow(open, Some(SESSION));
            router.sync();
            assert_eq!(router.capture_state(), CaptureState::Released);
        }
        // Nor a summoned overlay.
        router.engage();
        router.summon_hud();
        router.target().set_flow(false, Some(SESSION));
        router.sync();
        router.target().set_flow(true, Some(SESSION));
        router.sync();
        assert_eq!(router.capture_state(), CaptureState::Released);
    }

    #[test]
    fn playback_starting_in_a_background_window_does_not_capture() {
        let mut router = InputRouter::new(Recorder::default(), EngageMode::DESKTOP);
        router.target().set_flow(true, Some(SESSION));
        router.sync();
        assert_eq!(router.capture_state(), CaptureState::Released);
        // The attempt belonged to playback starting; the window coming forward later is not it.
        router.set_window_key(true);
        router.sync();
        assert_eq!(router.capture_state(), CaptureState::Released);
    }

    #[test]
    fn losing_key_status_releases_capture_and_everything_held() {
        let mut router = captured();
        router.handle(key(VK_A, true, 0));
        let routed = router.set_window_key(false);
        assert_eq!(router.capture_state(), CaptureState::Released);
        assert!(routed.capture.is_some_and(|o| o.release_held));
        assert_eq!(router.target().bursts.get(), 1);
        // Regaining it does not recapture, and A's release is no longer the game's.
        router.set_window_key(true);
        assert_eq!(router.capture_state(), CaptureState::Released);
        assert_eq!(
            router.handle(key(VK_A, false, 0)).disposition,
            Disposition::PassToUi
        );
    }

    #[test]
    fn nothing_is_routed_while_the_window_is_not_key() {
        // Even with capture engaged behind the router's back (another caller of the target, a
        // focus change racing an engage), a window that is not key forwards nothing.
        let mut router = released();
        router.set_window_key(false);
        router.target().capture(CaptureEvent::Engage {
            pointer_lock: true,
            keyboard_lock: true,
        });
        assert_eq!(router.capture_state(), CaptureState::PointerLocked);
        drain(&router);
        for raw in [
            key(VK_A, true, 0),
            RawInput::Button {
                platform: MAC,
                button: 0,
                pressed: true,
            },
            RawInput::PointerDelta { dx: 3.0, dy: 1.0 },
            RawInput::Scroll {
                platform: MAC,
                dx: 0.0,
                dy: 3.0,
                precise: true,
            },
        ] {
            assert_eq!(router.handle(raw).disposition, Disposition::PassToUi);
        }
        assert!(drain(&router).is_empty());
    }

    // --- gamepads ------------------------------------------------------------------------------

    fn t0() -> Instant {
        Instant::now()
    }

    fn ms(base: Instant, millis: u64) -> Instant {
        base + Duration::from_millis(millis)
    }

    fn pad(id: u64) -> GamepadSnapshot {
        GamepadSnapshot::new(id)
    }

    fn pressed(id: u64, button: GamepadButton) -> GamepadSnapshot {
        let mut snapshot = pad(id);
        snapshot.set(button, 1.0);
        snapshot
    }

    fn gp(index: u32, snapshot: &GamepadSnapshot) -> InputEvent {
        let (buttons, axes) = snapshot.wire_state();
        InputEvent::Gamepad {
            index,
            buttons,
            axes,
        }
    }

    /// A router that has seen pad `id` at rest, so it forwards it.
    fn with_pad(id: u64, now: Instant) -> Router {
        let mut router = released();
        router.gamepads(now, &[pad(id)]);
        drain(&router);
        router
    }

    #[test]
    fn gamepad_state_maps_to_the_w3c_order_with_y_down_positive() {
        let mut snapshot = pad(7);
        snapshot.set(GamepadButton::East, 1.0);
        snapshot.set(GamepadButton::RightTrigger, 0.4);
        snapshot.left_y = 1.0; // pushed up
        snapshot.right_x = 2.0; // out of range
        let (buttons, axes) = snapshot.wire_state();
        assert_eq!(buttons.len(), STANDARD_GAMEPAD_BUTTONS);
        assert_eq!(buttons[1], 1.0);
        assert_eq!(buttons[7], 0.4, "triggers stay analog");
        assert_eq!(axes, vec![0.0, -1.0, 1.0, 0.0]);
        assert_eq!(axes.len(), STANDARD_GAMEPAD_AXES);
        assert!(
            axes.iter().all(|a| a.to_bits() != (-0.0f64).to_bits()),
            "no -0 on the wire"
        );
    }

    #[test]
    fn disagreement_the_guide_button_is_sent_and_released_like_any_other() {
        // macOS and tvOS sent 17 buttons (guide at 16); Linux 16. 17 it is, burst included.
        let now = t0();
        let mut router = with_pad(1, now);
        let guide = pressed(1, GamepadButton::Guide);
        router.gamepads(ms(now, 10), &[guide]);
        let sent = drain(&router);
        assert_eq!(sent, vec![gp(0, &guide)]);
        let InputEvent::Gamepad { buttons, .. } = &sent[0] else {
            unreachable!()
        };
        assert_eq!(buttons.len(), 17);
        assert_eq!(buttons[16], 1.0, "the guide press reaches the host");

        // The release burst zeroes it: its zero state covers index 16.
        router.set_window_key(false);
        drain(&router);
        let InputEvent::Gamepad { buttons, .. } = InputEvent::gamepad_zero_state(0) else {
            unreachable!()
        };
        assert_eq!(buttons.len(), 17);

        // And a guide still held when the window comes back is waited out.
        router.set_window_key(true);
        router.gamepads(ms(now, 20), &[guide]);
        assert!(drain(&router).is_empty(), "held guide: not at rest");
    }

    #[test]
    fn pads_are_numbered_densely_and_move_down_when_one_leaves() {
        // Amendment 80 (#343): a controller takes the next number, and when one leaves every
        // controller above it moves down, so the numbers stay 0..n and a lone controller is 0.
        let now = t0();
        let mut router = released();
        router.gamepads(now, &[pad(30), pad(10), pad(20)]);
        assert_eq!(router.gamepad_index(30), Some(0));
        assert_eq!(router.gamepad_index(10), Some(1));
        assert_eq!(router.gamepad_index(20), Some(2));
        // Pad 10 unplugged: pad 20 moves down to 1; pad 30, below it, keeps 0.
        router.gamepads(ms(now, 10), &[pad(30), pad(20)]);
        assert_eq!(router.gamepad_index(30), Some(0));
        assert_eq!(router.gamepad_index(20), Some(1));
        // A new pad takes the next number.
        router.gamepads(ms(now, 20), &[pad(30), pad(20), pad(40)]);
        assert_eq!(router.gamepad_index(40), Some(2));
        // Pad 30 unplugged: the others move down, so pad 20 is 0 and pad 40 is 1.
        router.gamepads(ms(now, 30), &[pad(20), pad(40)]);
        assert_eq!(router.gamepad_index(20), Some(0));
        assert_eq!(router.gamepad_index(40), Some(1));
        assert_eq!(router.gamepad_index(30), None);
    }

    #[test]
    fn a_lone_remaining_controller_drives_pad_zero_and_its_old_number_rests() {
        // The node agent presents one pad, 0, and drops every other number (amendment 80): the
        // controller left behind at 1 must move to 0, and nothing may stay held at 1.
        let now = t0();
        let mut router = released();
        router.gamepads(now, &[pad(1), pad(2)]);
        drain(&router);
        let b = pressed(2, GamepadButton::South);
        router.gamepads(ms(now, 10), &[pad(1), b]);
        assert_eq!(drain(&router), vec![gp(1, &b)]);
        // Pad 1, at rest at 0, unplugged: 1 rests on the host, then pad 2 is sent again as 0.
        router.gamepads(ms(now, 20), &[b]);
        assert_eq!(
            drain(&router),
            vec![InputEvent::gamepad_zero_state(1), gp(0, &b)]
        );
        assert_eq!(router.gamepad_index(2), Some(0));
    }

    #[test]
    fn a_controller_at_rest_that_moves_down_is_announced_under_its_new_number() {
        let now = t0();
        let mut router = released();
        router.gamepads(now, &[pad(1), pad(2)]);
        drain(&router);
        router.gamepads(ms(now, 10), &[pad(2)]);
        assert_eq!(
            drain(&router),
            vec![gp(0, &pad(2))],
            "nothing was off rest, so nothing rests; the moved pad is sent again as 0"
        );
        assert_eq!(router.gamepad_index(2), Some(0));
        // Once on the host, an unchanged state is not sent again.
        router.gamepads(ms(now, 20), &[pad(2)]);
        assert!(drain(&router).is_empty());
        let b = pressed(2, GamepadButton::South);
        router.gamepads(ms(now, 30), &[b]);
        assert_eq!(drain(&router), vec![gp(0, &b)]);
    }

    #[test]
    fn a_pad_moving_into_zero_with_start_held_does_not_summon_until_start_is_pressed_again() {
        let now = t0();
        let mut router = released();
        router.gamepads(now, &[pad(1), pad(2)]);
        drain(&router);
        let start = pressed(2, GamepadButton::Start);
        router.gamepads(ms(now, 10), &[pad(1), start]);
        drain(&router);
        // Pad 1 leaves; pad 2 moves into 0 with Start still held, well past the hold time.
        router.gamepads(ms(now, 20), &[start]);
        let routed = router.gamepads(ms(now, 2_000), &[start]);
        assert!(
            routed.capture.is_none(),
            "a hold begun on 1 does not summon on 0"
        );
        // Released, then held on 0: that summons.
        router.gamepads(ms(now, 2_100), &[pad(2)]);
        router.gamepads(ms(now, 2_200), &[start]);
        let routed = router.gamepads(ms(now, 2_200 + MENU_HOLD.as_millis() as u64 + 10), &[start]);
        assert!(routed.capture.is_some(), "a hold begun on 0 summons");
    }

    #[test]
    fn several_pads_unplugged_at_once_close_the_gaps() {
        let now = t0();
        let mut router = released();
        router.gamepads(now, &[pad(1), pad(2), pad(3), pad(4)]);
        drain(&router);
        router.gamepads(ms(now, 10), &[pad(2), pad(4)]);
        assert_eq!(router.gamepad_index(2), Some(0));
        assert_eq!(router.gamepad_index(4), Some(1));
        assert_eq!(router.gamepad_index(1), None);
        assert_eq!(router.gamepad_index(3), None);
    }

    #[test]
    fn disagreement_a_fifth_pad_is_ignored() {
        // macOS capped at 4; Linux had no cap; tvOS used one pad.
        let now = t0();
        let mut router = released();
        let pads: Vec<_> = (1..=5).map(pad).collect();
        router.gamepads(now, &pads);
        assert_eq!(
            drain(&router).len(),
            4,
            "four pads announce their rest state"
        );
        let mut five = pads.clone();
        five[4].set(GamepadButton::South, 1.0);
        router.gamepads(ms(now, 10), &five);
        assert_eq!(router.gamepad_index(5), None);
        assert!(drain(&router).is_empty());
    }

    // --- amendment 80, the renumbering erratum (#207) ------------------------------------------
    //
    // When a controller disconnects: (1) every controller above it moves down one number;
    // (2) before that, one all-rest `gp` goes out for the freed number and for each higher number
    // in use, unless the host already holds it at rest; (3) the full current state of each moved
    // controller goes out under its new number, even if unchanged.

    /// A router that has announced `ids` at rest, numbered in order.
    fn with_pads(ids: &[u64], now: Instant) -> Router {
        let mut router = released();
        router.gamepads(now, &ids.iter().copied().map(pad).collect::<Vec<_>>());
        drain(&router);
        router
    }

    fn rest(index: u32) -> InputEvent {
        InputEvent::gamepad_zero_state(index)
    }

    /// What a host presenting `pads` pads holds after `events`: the last state per number, each at
    /// rest until told otherwise, and a `gp` numbered `pads` or higher dropped without a word.
    fn host_pads(pads: usize, events: &[InputEvent]) -> Vec<PadState> {
        let mut held = vec![zero_state(); pads];
        for event in events {
            if let InputEvent::Gamepad {
                index,
                buttons,
                axes,
            } = event
            {
                if let Some(pad) = held.get_mut(*index as usize) {
                    *pad = (buttons.clone(), axes.clone());
                }
            }
        }
        held
    }

    #[test]
    fn erratum_1_every_controller_above_the_one_that_left_moves_down_one_number() {
        let now = t0();
        for leaver in 1..=4u64 {
            let mut router = with_pads(&[1, 2, 3, 4], now);
            let left: Vec<_> = (1..=4).filter(|id| *id != leaver).map(pad).collect();
            router.gamepads(ms(now, 10), &left);
            assert_eq!(router.gamepad_index(leaver), None);
            for id in (1..=4).filter(|id| *id != leaver) {
                let before = id as u32 - 1;
                let expected = if id > leaver { before - 1 } else { before };
                assert_eq!(
                    router.gamepad_index(id),
                    Some(expected),
                    "{leaver} left: {id}"
                );
            }
        }
    }

    #[test]
    fn erratum_2_the_freed_number_and_each_higher_one_rest_before_the_moved_state_goes_out() {
        // Three pads, the middle one leaves mid-press while the one above it holds a button.
        let now = t0();
        let mut router = with_pads(&[1, 2, 3], now);
        let a = pressed(2, GamepadButton::South);
        let b = pressed(3, GamepadButton::East);
        router.gamepads(ms(now, 10), &[pad(1), a, b]);
        assert_eq!(drain(&router), vec![gp(1, &a), gp(2, &b)]);
        router.gamepads(ms(now, 20), &[pad(1), b]);
        assert_eq!(
            drain(&router),
            vec![rest(1), rest(2), gp(1, &b)],
            "0 did not move, so nothing is said about it"
        );
    }

    #[test]
    fn erratum_2_a_number_the_host_already_holds_at_rest_is_not_rested_again() {
        // The leaver was at rest: only the number the survivor held is rested. And a number whose
        // rest came from a release burst (the record forgets it) is at rest too.
        let now = t0();
        let mut router = with_pads(&[1, 2, 3], now);
        let b = pressed(3, GamepadButton::East);
        router.gamepads(ms(now, 10), &[pad(1), pad(2), b]);
        drain(&router);
        router.gamepads(ms(now, 20), &[pad(1), b]);
        assert_eq!(drain(&router), vec![rest(2), gp(1, &b)]);

        router.target().burst();
        assert_eq!(drain(&router), vec![rest(0), rest(1), rest(2)]);
        router.gamepads(ms(now, 30), &[pad(3)]);
        assert_eq!(drain(&router), vec![gp(0, &pad(3))]);
    }

    #[test]
    fn erratum_2_a_stick_barely_off_rest_counts_as_held() {
        // Inside the wait-for-rest threshold, but not the all-rest state: the host holds it.
        let now = t0();
        let mut router = with_pads(&[1], now);
        let mut drift = pad(1);
        drift.left_x = 0.05;
        router.gamepads(ms(now, 10), &[drift]);
        drain(&router);
        router.gamepads(ms(now, 20), &[]);
        assert_eq!(drain(&router), vec![rest(0)]);
    }

    #[test]
    fn erratum_3_the_survivor_of_two_keeps_its_held_button_under_number_zero() {
        // Also what each host sees: one presenting two pads and one presenting only pad 0, which
        // never saw the press while it was number 1.
        let now = t0();
        let mut router = released();
        let b = pressed(2, GamepadButton::East);
        router.gamepads(now, &[pad(1), pad(2)]);
        router.gamepads(ms(now, 10), &[pad(1), b]);
        let before = drain(&router);
        router.gamepads(ms(now, 20), &[b]);
        let after = drain(&router);
        assert_eq!(after, vec![rest(1), gp(0, &b)]);

        let all: Vec<_> = before.into_iter().chain(after).collect();
        assert_eq!(host_pads(2, &all), vec![b.wire_state(), zero_state()]);
        assert_eq!(host_pads(1, &all), vec![b.wire_state()]);
    }

    #[test]
    fn erratum_3_a_moved_controller_is_announced_even_at_rest_and_even_if_unchanged() {
        let now = t0();
        // At rest, onto a number the host already holds at rest.
        let mut router = with_pads(&[1, 2, 3], now);
        router.gamepads(ms(now, 1), &[pad(2), pad(3)]);
        assert_eq!(
            drain(&router),
            vec![gp(0, &pad(2)), gp(1, &pad(3))],
            "at once: the move does not wait out the rate cap"
        );
        // Holding the very button the one that left held.
        let a = pressed(2, GamepadButton::South);
        let also_a = pressed(3, GamepadButton::South);
        router.gamepads(ms(now, 10), &[a, also_a]);
        drain(&router);
        router.gamepads(ms(now, 20), &[also_a]);
        assert_eq!(drain(&router), vec![rest(0), rest(1), gp(0, &also_a)]);
    }

    #[test]
    fn erratum_3_the_moved_state_is_the_current_one_not_the_last_one_sent() {
        // The survivor's press changed in the same report the other left in.
        let now = t0();
        let mut router = with_pads(&[1, 2], now);
        router.gamepads(ms(now, 10), &[pad(1), pressed(2, GamepadButton::East)]);
        drain(&router);
        let x = pressed(2, GamepadButton::West);
        router.gamepads(ms(now, 20), &[x]);
        assert_eq!(drain(&router), vec![rest(1), gp(0, &x)]);
    }

    #[test]
    fn erratum_a_moved_controller_still_waiting_for_rest_is_announced_once_it_rests() {
        // Held since it was plugged in, so the game has never had it: moving does not let the
        // press through, and its first rest is announced under the new number.
        let now = t0();
        let mut router = with_pads(&[1], now);
        let b = pressed(2, GamepadButton::East);
        router.gamepads(ms(now, 10), &[pad(1), b]);
        router.gamepads(ms(now, 20), &[b]);
        assert_eq!(router.gamepad_index(2), Some(0));
        assert!(drain(&router).is_empty());
        router.gamepads(ms(now, 30), &[pad(2)]);
        assert_eq!(drain(&router), vec![gp(0, &pad(2))]);
    }

    #[test]
    fn a_fifth_controller_takes_the_number_freed_when_one_of_the_four_leaves() {
        // Ignored while four are connected (`disagreement_a_fifth_pad_is_ignored`); then it is a
        // new controller under the lowest free number, 3 once the others have moved down.
        let now = t0();
        let mut router = with_pads(&[1, 2, 3, 4], now);
        let d = pressed(4, GamepadButton::North);
        router.gamepads(ms(now, 10), &[pad(1), pad(2), pad(3), d, pad(5)]);
        drain(&router);
        router.gamepads(ms(now, 20), &[pad(1), pad(3), d, pad(5)]);
        assert_eq!(router.gamepad_index(5), Some(3));
        assert_eq!(
            drain(&router),
            vec![rest(3), gp(1, &pad(3)), gp(2, &d)],
            "the host already holds 3 at rest, which is the fifth's state: nothing to add"
        );
        let e = pressed(5, GamepadButton::South);
        router.gamepads(ms(now, 30), &[pad(1), pad(3), d, e]);
        assert_eq!(drain(&router), vec![gp(3, &e)]);
    }

    #[test]
    fn a_fifth_controller_holding_a_button_waits_for_rest_when_it_takes_a_number() {
        let now = t0();
        let mut router = with_pads(&[1, 2, 3, 4], now);
        let e = pressed(5, GamepadButton::South);
        router.gamepads(ms(now, 10), &[pad(1), pad(2), pad(3), pad(4), e]);
        router.gamepads(ms(now, 20), &[pad(1), pad(2), pad(3), e]);
        assert_eq!(router.gamepad_index(5), Some(3));
        assert!(drain(&router).is_empty(), "held from before: not a press");
        router.gamepads(ms(now, 30), &[pad(1), pad(2), pad(3), pad(5)]);
        router.gamepads(ms(now, 40), &[pad(1), pad(2), pad(3), e]);
        assert_eq!(drain(&router), vec![gp(3, &e)]);
    }

    #[test]
    fn a_pad_replaced_within_one_report_leaves_and_the_new_one_takes_the_last_number() {
        // How every shell reports another pad in an old one's place: a new id. The survivor moves
        // down and the newcomer waits for rest behind it.
        let now = t0();
        let mut router = with_pads(&[1, 2], now);
        let a = pressed(1, GamepadButton::South);
        router.gamepads(ms(now, 10), &[a, pad(2)]);
        drain(&router);
        let held = pressed(9, GamepadButton::South);
        router.gamepads(ms(now, 20), &[held, pad(2)]);
        assert_eq!(router.gamepad_index(2), Some(0));
        assert_eq!(router.gamepad_index(9), Some(1));
        assert_eq!(drain(&router), vec![rest(0), gp(0, &pad(2))]);
    }

    /// What the browser build's page reports for pads in `slots`: `(Gamepad.index, name, the
    /// buttons held)`.
    fn browser(slots: &[(u32, &str, &[usize])]) -> Vec<GamepadSnapshot> {
        let report: Vec<_> = slots
            .iter()
            .map(|(index, name, held)| {
                let buttons: Vec<f64> = (0..STANDARD_GAMEPAD_BUTTONS)
                    .map(|button| f64::from(u8::from(held.contains(&button))))
                    .collect();
                serde_json::json!({
                    "index": index, "id": name, "buttons": buttons, "axes": [0, 0, 0, 0],
                })
            })
            .collect();
        browser_gamepads(&serde_json::Value::from(report).to_string())
    }

    #[test]
    fn a_lone_browser_pad_at_index_one_is_sent_as_zero() {
        let now = t0();
        let mut router = released();
        router.gamepads(now, &browser(&[(1, "Pad A", &[])]));
        router.gamepads(ms(now, 10), &browser(&[(1, "Pad A", &[0])]));
        assert_eq!(
            drain(&router),
            vec![rest(0), gp(0, &pressed(1, GamepadButton::South))]
        );
        // And so is the one left at index 1 when the pad at 0 leaves, its button still held.
        let mut router = released();
        router.gamepads(now, &browser(&[(0, "Pad A", &[]), (1, "Pad A", &[])]));
        router.gamepads(
            ms(now, 10),
            &browser(&[(0, "Pad A", &[]), (1, "Pad A", &[1])]),
        );
        drain(&router);
        router.gamepads(ms(now, 20), &browser(&[(1, "Pad A", &[1])]));
        assert_eq!(
            drain(&router),
            vec![rest(1), gp(0, &pressed(1, GamepadButton::East))]
        );
    }

    #[test]
    fn a_browser_slot_taken_by_another_pad_or_a_pad_in_another_slot_is_a_new_controller() {
        // Either way the old controller has disconnected. Taking the newcomer for the old one
        // would hand it a number and let a button it was already holding through as a press.
        let now = t0();
        for newcomer in [(0, "Pad B"), (2, "Pad A")] {
            let mut router = released();
            router.gamepads(now, &browser(&[(0, "Pad A", &[]), (1, "Pad C", &[])]));
            router.gamepads(
                ms(now, 10),
                &browser(&[(0, "Pad A", &[0]), (1, "Pad C", &[])]),
            );
            drain(&router);
            let (index, name) = newcomer;
            router.gamepads(
                ms(now, 20),
                &browser(&[(1, "Pad C", &[]), (index, name, &[0])]),
            );
            assert_eq!(
                drain(&router),
                vec![rest(0), gp(0, &pad(1))],
                "{newcomer:?}: the survivor is 0, the newcomer's held button waits"
            );
            router.gamepads(
                ms(now, 30),
                &browser(&[(1, "Pad C", &[]), (index, name, &[])]),
            );
            router.gamepads(
                ms(now, 40),
                &browser(&[(1, "Pad C", &[]), (index, name, &[0])]),
            );
            assert_eq!(
                drain(&router),
                vec![gp(1, &pressed(1, GamepadButton::South))],
                "{newcomer:?}"
            );
        }
    }

    /// Pads 1 and 2 connected and announced, 2 holding East on the host.
    fn two_pads_second_held(now: Instant) -> (Router, GamepadSnapshot) {
        let mut router = with_pads(&[1, 2], now);
        let b = pressed(2, GamepadButton::East);
        router.gamepads(ms(now, 10), &[pad(1), b]);
        assert_eq!(drain(&router), vec![gp(1, &b)]);
        (router, b)
    }

    /// Input flows again and pad 2, alone, is number 0: its held button is waited out, its rest is
    /// announced under 0, and its next press reaches the game.
    fn resumes_as_zero(router: &mut Router, from: Instant, b: GamepadSnapshot) {
        router.gamepads(ms(from, 10), &[b]);
        assert!(drain(router).is_empty(), "held across the gate: not sent");
        router.gamepads(ms(from, 20), &[pad(2)]);
        assert_eq!(drain(router), vec![gp(0, &pad(2))]);
        router.gamepads(ms(from, 30), &[b]);
        assert_eq!(drain(router), vec![gp(0, &b)]);
        assert_eq!(router.gamepad_index(2), Some(0));
    }

    #[test]
    fn a_controller_leaving_after_capture_was_released_renumbers_from_rest() {
        let now = t0();
        let mut router = with_pads(&[1, 2], now);
        router.engage();
        let b = pressed(2, GamepadButton::East);
        router.gamepads(ms(now, 10), &[pad(1), b]);
        drain(&router);
        router.release();
        assert_eq!(drain(&router), vec![rest(0), rest(1)]);
        resumes_as_zero(&mut router, ms(now, 20), b);
    }

    #[test]
    fn a_controller_leaving_while_the_window_is_not_key_renumbers_from_rest() {
        let now = t0();
        // Noticed once the window is back: no shell polls while it is not key.
        let (mut router, b) = two_pads_second_held(now);
        router.set_window_key(false);
        assert_eq!(drain(&router), vec![rest(0), rest(1)]);
        router.set_window_key(true);
        resumes_as_zero(&mut router, ms(now, 20), b);
        // Reported while it is away.
        let (mut router, b) = two_pads_second_held(now);
        router.set_window_key(false);
        drain(&router);
        router.gamepads(ms(now, 20), &[b]);
        assert!(drain(&router).is_empty());
        router.set_window_key(true);
        resumes_as_zero(&mut router, ms(now, 30), b);
    }

    #[test]
    fn a_controller_leaving_while_the_menu_has_the_pads_renumbers_from_rest() {
        let now = t0();
        let (mut router, b) = two_pads_second_held(now);
        router.set_pads_to_ui(true);
        assert_eq!(drain(&router), vec![rest(1)]);
        router.gamepads(ms(now, 20), &[b]);
        router.gamepads(ms(now, 30), &[pad(2)]);
        assert!(drain(&router).is_empty(), "the menu has the pad");
        router.set_pads_to_ui(false);
        resumes_as_zero(&mut router, ms(now, 40), b);
    }

    #[test]
    fn a_controller_leaving_right_after_a_summon_renumbers_from_rest() {
        let now = t0();
        let (mut router, b) = two_pads_second_held(now);
        router.summon_hud();
        assert_eq!(drain(&router), vec![rest(0), rest(1)]);
        resumes_as_zero(&mut router, ms(now, 20), b);
    }

    #[test]
    fn a_controller_leaving_mid_start_hold_takes_the_summon_with_it() {
        let now = t0();
        let (mut router, b) = two_pads_second_held(now);
        let start = pressed(1, GamepadButton::Start);
        router.gamepads(ms(now, 20), &[start, b]);
        drain(&router);
        router.gamepads(ms(now, 300), &[b]);
        assert_eq!(drain(&router), vec![rest(0), rest(1), gp(0, &b)]);
        assert!(router.gamepads(ms(now, 900), &[b]).capture.is_none());
    }

    #[test]
    fn a_start_hold_on_zero_outlives_another_controller_leaving() {
        let now = t0();
        let mut router = with_pads(&[1, 2, 3], now);
        let start = pressed(1, GamepadButton::Start);
        let b = pressed(3, GamepadButton::East);
        router.gamepads(ms(now, 10), &[start, pad(2), b]);
        drain(&router);
        let routed = router.gamepads(ms(now, 520), &[start, b]);
        assert!(routed.capture.is_some_and(|outcome| outcome.open_hud));
        assert_eq!(
            drain(&router),
            vec![rest(2), gp(1, &b), rest(0), rest(1), rest(2)],
            "moved first, then the summon rests every number"
        );
    }

    #[test]
    fn a_controller_leaving_while_playback_is_interrupted_renumbers_from_rest() {
        let now = t0();
        let (mut router, b) = two_pads_second_held(now);
        router.target().exit_playback();
        assert_eq!(drain(&router), vec![rest(0), rest(1)]);
        router.gamepads(ms(now, 20), &[b]);
        assert!(drain(&router).is_empty(), "core's gate is closed");
        router.target().set_flow(true, Some(SESSION));
        resumes_as_zero(&mut router, ms(now, 30), b);
    }

    #[test]
    fn a_rest_the_host_did_not_get_is_sent_again_though_its_number_has_no_controller() {
        // Rule 2's exception reads the record of what the host got, not of what was tried: a
        // refused rest leaves the number held there, and with no controller left on it nothing
        // else would ever lift it.
        let now = t0();
        let (mut router, b) = two_pads_second_held(now);
        router.target().failing.set(true);
        router.gamepads(ms(now, 20), &[b]);
        router.target().failing.set(false);
        router.gamepads(ms(now, 30), &[b]);
        let mut sent = drain(&router);
        assert_eq!(sent, vec![rest(1), gp(0, &b)], "refused by the engine");
        router.gamepads(ms(now, 40), &[b]);
        sent.extend(drain(&router));
        assert_eq!(sent.len(), 2, "once each");

        // Dropped at core's closed gate, after an exit burst the engine refused.
        let (mut router, _) = two_pads_second_held(now);
        router.target().failing.set(true);
        router.target().exit_playback();
        router.target().failing.set(false);
        router.gamepads(ms(now, 20), &[]);
        assert!(drain(&router).is_empty(), "the gate is closed");
        router.target().set_flow(true, Some(SESSION));
        router.gamepads(ms(now, 30), &[]);
        assert_eq!(drain(&router), vec![rest(1)]);
        router.gamepads(ms(now, 40), &[]);
        assert!(drain(&router).is_empty());
    }

    #[test]
    fn a_refused_rest_is_sent_again_though_the_moved_controller_is_held_back() {
        // The number's new owner is not being forwarded (waiting for rest; the menu has it), so
        // its state cannot stand in for the rest the host never got.
        let now = t0();
        let a = pressed(1, GamepadButton::South);
        let b = pressed(2, GamepadButton::East);
        for menu in [false, true] {
            let mut router = with_pads(&[1], now);
            router.gamepads(ms(now, 10), &[a]);
            router.gamepads(ms(now, 20), &[a, b]);
            assert_eq!(drain(&router), vec![gp(0, &a)]);
            router.target().failing.set(true);
            router.set_pads_to_ui(menu);
            router.gamepads(ms(now, 30), &[b]);
            router.target().failing.set(false);
            router.gamepads(ms(now, 40), &[b]);
            assert_eq!(drain(&router), vec![rest(0)], "menu: {menu}");
        }
    }

    #[test]
    fn a_refused_announcement_is_sent_again_though_the_last_owner_left_the_same_state() {
        // Rule 3 is "even if unchanged": the record for 0 is the leaver's rest, equal to the
        // survivor's, and must not pass for the announcement the engine refused.
        let now = t0();
        let mut router = with_pads(&[1, 2], now);
        router.target().failing.set(true);
        router.gamepads(ms(now, 10), &[pad(2)]);
        router.target().failing.set(false);
        router.gamepads(ms(now, 20), &[pad(2)]);
        assert_eq!(drain(&router), vec![gp(0, &pad(2))]);
        router.gamepads(ms(now, 30), &[pad(2)]);
        assert!(drain(&router).is_empty(), "once");
    }

    #[test]
    fn a_new_session_numbers_and_announces_the_controllers_that_are_left() {
        let now = t0();
        let (mut router, _) = two_pads_second_held(now);
        router.target().exit_playback();
        drain(&router);
        router.target().set_flow(true, Some(NEXT_SESSION));
        router.gamepads(ms(now, 20), &[pad(2), pad(3)]);
        assert_eq!(drain(&router), vec![gp(0, &pad(2)), gp(1, &pad(3))]);
    }

    #[test]
    fn disagreement_pads_are_forwarded_while_released_and_gated_on_the_window_being_key() {
        // Not capture-gated (macOS; the web gates on capture); Linux had no frontmost gate.
        let now = t0();
        let mut router = with_pad(1, now);
        assert_eq!(router.capture_state(), CaptureState::Released);
        let a = pressed(1, GamepadButton::South);
        router.gamepads(ms(now, 10), &[a]);
        assert_eq!(drain(&router), vec![gp(0, &a)]);

        router.set_window_key(false);
        drain(&router);
        let b = pressed(1, GamepadButton::East);
        router.gamepads(ms(now, 20), &[b]);
        assert!(
            drain(&router).is_empty(),
            "nothing while the window is not key"
        );
    }

    #[test]
    fn a_pad_is_sent_only_when_its_state_changes() {
        let now = t0();
        let mut router = with_pad(1, now);
        let a = pressed(1, GamepadButton::South);
        for step in 1..=5 {
            router.gamepads(ms(now, step * 10), &[a]);
        }
        assert_eq!(drain(&router), vec![gp(0, &a)]);
    }

    #[test]
    fn disagreement_sends_are_capped_at_250_hz_and_the_newest_state_wins() {
        // macOS: 250 Hz with a trailing flush. tvOS had no cap.
        let now = t0();
        let mut router = with_pad(1, now);
        let mut stick = pad(1);
        stick.left_x = 0.2;
        router.gamepads(ms(now, 10), &[stick]);
        stick.left_x = 0.3;
        router.gamepads(ms(now, 11), &[stick]); // inside 4 ms: held
        stick.left_x = 0.4;
        router.gamepads(ms(now, 12), &[stick]); // replaces the held one
        assert_eq!(drain(&router).len(), 1);
        router.tick(ms(now, 13));
        assert!(drain(&router).is_empty(), "still inside the interval");
        router.tick(ms(now, 14));
        assert_eq!(drain(&router), vec![gp(0, &stick)]);
        assert_eq!(GAMEPAD_MIN_INTERVAL, Duration::from_millis(4));

        // No periodic resend: tvOS resent a held state at 60 Hz; the reliable, ordered channel
        // makes that useless. A second of polls and ticks with the stick still held sends
        // nothing more, so the trailing flush does not keep re-sending what it flushed.
        for step in 2..=100 {
            router.tick(ms(now, step * 10));
            router.gamepads(ms(now, step * 10 + 1), &[stick]);
        }
        assert!(drain(&router).is_empty());
    }

    #[test]
    fn disagreement_a_new_pad_waits_until_it_is_seen_at_rest() {
        // tvOS waited for neutral; macOS and Linux did not.
        let now = t0();
        let mut router = released();
        let a = pressed(1, GamepadButton::South);
        router.gamepads(now, &[a]);
        router.gamepads(ms(now, 10), &[a]);
        assert!(drain(&router).is_empty(), "held from the start: not sent");
        let mut nearly = pad(1);
        nearly.left_x = 0.1; // inside the 0.15 axis threshold
        router.gamepads(ms(now, 20), &[nearly]);
        router.gamepads(ms(now, 30), &[a]);
        assert_eq!(drain(&router), vec![gp(0, &nearly), gp(0, &a)]);
    }

    #[test]
    fn disagreement_pads_wait_for_rest_after_the_window_comes_back() {
        let now = t0();
        let mut router = with_pad(1, now);
        let a = pressed(1, GamepadButton::South);
        router.gamepads(ms(now, 10), &[a]);
        router.set_window_key(false); // the core zeroes the pad on the host
        router.set_window_key(true);
        drain(&router);
        router.gamepads(ms(now, 20), &[a]);
        assert!(
            drain(&router).is_empty(),
            "the held A does not land as a new press"
        );
        router.gamepads(ms(now, 30), &[pad(1)]);
        assert!(
            drain(&router).is_empty(),
            "at rest: the host already has a zero state"
        );
        router.gamepads(ms(now, 40), &[a]);
        assert_eq!(drain(&router), vec![gp(0, &a)]);
    }

    #[test]
    fn unplugging_an_engaged_pad_zeroes_it() {
        let now = t0();
        let mut router = with_pad(1, now);
        router.gamepads(ms(now, 10), &[pressed(1, GamepadButton::South)]);
        drain(&router);
        router.gamepads(ms(now, 20), &[]);
        assert_eq!(drain(&router), vec![InputEvent::gamepad_zero_state(0)]);
        assert_eq!(router.gamepad_index(1), None, "the index is free again");
    }

    #[test]
    fn unplugging_a_pad_at_rest_sends_nothing() {
        let now = t0();
        let mut router = with_pad(1, now);
        router.gamepads(ms(now, 10), &[]);
        assert!(drain(&router).is_empty());
    }

    #[test]
    fn holding_start_on_pad_zero_summons_the_hud_and_still_forwards_the_press() {
        let now = t0();
        let mut router = with_pad(1, now);
        let start = pressed(1, GamepadButton::Start);
        router.gamepads(ms(now, 10), &[start]);
        assert_eq!(
            drain(&router),
            vec![gp(0, &start)],
            "the press is forwarded"
        );
        let routed = router.gamepads(ms(now, 400), &[start]);
        assert!(routed.capture.is_none(), "not yet");
        let routed = router.gamepads(ms(now, 510), &[start]);
        assert!(routed.capture.is_some_and(|o| o.open_hud));
        // The summon's burst releases Start on the host; once per hold, and the still-held Start
        // is not resent after the zeroing.
        assert!(router.gamepads(ms(now, 900), &[start]).capture.is_none());
        assert_eq!(drain(&router), vec![InputEvent::gamepad_zero_state(0)]);
    }

    #[test]
    fn pads_given_to_the_menu_rest_on_the_host_and_come_back_after_rest() {
        let now = t0();
        let mut router = with_pad(1, now);
        let a = pressed(1, GamepadButton::South);
        router.gamepads(ms(now, 10), &[a]);
        assert_eq!(drain(&router), vec![gp(0, &a)]);
        router.set_pads_to_ui(true);
        assert!(router.pads_to_ui());
        assert_eq!(
            drain(&router),
            vec![InputEvent::gamepad_zero_state(0)],
            "what the host holds goes to rest"
        );
        // The menu's presses reach nothing on the host.
        let b = pressed(1, GamepadButton::East);
        router.gamepads(ms(now, 60), &[b]);
        router.gamepads(ms(now, 120), &[pad(1)]);
        assert!(drain(&router).is_empty(), "the menu has the pad");
        // Back to the game: the press that closed the menu waits for rest.
        router.set_pads_to_ui(false);
        router.gamepads(ms(now, 180), &[b]);
        assert!(drain(&router).is_empty(), "held across the close: not sent");
        router.gamepads(ms(now, 240), &[pad(1)]);
        router.gamepads(ms(now, 300), &[a]);
        assert_eq!(drain(&router), vec![gp(0, &a)]);
    }

    #[test]
    fn the_start_hold_still_summons_while_the_menu_has_the_pads() {
        let now = t0();
        let mut router = with_pad(1, now);
        router.set_pads_to_ui(true);
        let start = pressed(1, GamepadButton::Start);
        router.gamepads(ms(now, 10), &[start]);
        let routed = router.gamepads(ms(now, 600), &[start]);
        assert!(routed.capture.is_some_and(|o| o.open_hud));
        assert!(
            !drain(&router)
                .iter()
                .any(|event| matches!(event, InputEvent::Gamepad { buttons, .. } if buttons.iter().any(|b| *b > 0.5))),
            "Start never reaches the host"
        );
    }

    #[test]
    fn a_summon_from_outside_the_router_zeroes_the_pads_and_waits_for_rest() {
        // tvOS Play/Pause, a menu: no key, no pad. The summon still zeroes every pad on the host
        // and holds each back until it has been seen at rest.
        let now = t0();
        let mut router = with_pad(1, now);
        router.engage();
        let a = pressed(1, GamepadButton::South);
        router.gamepads(ms(now, 10), &[a]);
        assert_eq!(drain(&router), vec![gp(0, &a)]);

        let routed = router.summon_hud();
        assert!(routed.capture.is_some_and(|o| o.open_hud));
        assert_eq!(router.capture_state(), CaptureState::Released);
        assert_eq!(drain(&router), vec![InputEvent::gamepad_zero_state(0)]);

        router.gamepads(ms(now, 20), &[a]);
        assert!(drain(&router).is_empty(), "still held: not resent");
        router.gamepads(ms(now, 30), &[pad(1)]);
        router.gamepads(ms(now, 40), &[a]);
        assert_eq!(drain(&router), vec![gp(0, &a)], "a new press after rest");
    }

    #[test]
    fn a_summon_drops_a_rate_capped_pad_change_instead_of_sending_it_after() {
        // A change the rate cap held back predates the summon. Flushed after the burst zeroed the
        // pad, it would put the pre-summon stick back on the host.
        let now = t0();
        let mut router = with_pad(1, now);
        router.engage();
        let mut stick = pad(1);
        stick.left_x = 0.2;
        router.gamepads(ms(now, 10), &[stick]);
        assert_eq!(drain(&router), vec![gp(0, &stick)]);
        stick.left_x = 0.4;
        router.gamepads(ms(now, 11), &[stick]); // inside the interval: held back
        assert!(drain(&router).is_empty());

        router.summon_hud();
        assert_eq!(drain(&router), vec![InputEvent::gamepad_zero_state(0)]);
        router.tick(ms(now, 20));
        assert!(
            drain(&router).is_empty(),
            "the pre-summon state is not flushed onto the host"
        );
    }

    #[test]
    fn an_auto_capture_the_gate_turned_away_is_not_spent() {
        // The gate closed between the router reading it open and its engage arriving: nothing
        // engaged, so the session's one automatic capture is still owed when the gate reopens.
        let recorder = Recorder::default();
        recorder.set_flow(true, Some(SESSION));
        let mut router = InputRouter::new(recorder, EngageMode::DESKTOP);
        router.set_window_key(true);
        router.target().close_gate_on_engage.set(true);
        router.sync();
        assert_eq!(router.capture_state(), CaptureState::Released);

        router.target().set_flow(true, Some(SESSION));
        router.sync();
        assert_eq!(router.capture_state(), CaptureState::PointerLocked);
    }

    #[test]
    fn a_pad_whose_first_state_did_not_reach_the_host_is_announced_later() {
        // A resting first state is how the host learns of a pad. One the sink failed or dropped
        // announces nothing, so it is sent again rather than taken as the host's zero state.
        let now = t0();
        let mut router = released();
        router.target().failing.set(true);
        router.gamepads(now, &[pad(1)]);
        router.target().failing.set(false);
        router.gamepads(ms(now, 10), &[pad(1)]);
        assert_eq!(drain(&router), vec![gp(0, &pad(1))], "after a failed send");

        let mut router = released();
        router.target().set_flow(false, Some(SESSION));
        router.gamepads(now, &[pad(1)]);
        router.target().set_flow(true, Some(SESSION));
        router.gamepads(ms(now, 10), &[pad(1)]);
        assert_eq!(drain(&router), vec![gp(0, &pad(1))], "after a dropped send");
    }

    #[test]
    fn a_release_from_outside_the_router_releases_what_the_host_holds() {
        let mut router = captured();
        router.handle(key(VK_A, true, 0));
        let routed = router.release();
        assert!(routed
            .capture
            .is_some_and(|o| !o.open_hud && o.release_held));
        assert_eq!(router.capture_state(), CaptureState::Released);
        assert_eq!(drain(&router), vec![evdev(30, true), evdev(30, false)]);
        assert_eq!(
            router.handle(key(VK_A, false, 0)).disposition,
            Disposition::PassToUi
        );
    }

    #[test]
    fn the_pad_poll_runs_only_while_input_can_flow_and_fast_only_with_a_pad() {
        assert_eq!(
            gamepad_poll_interval(false, true, true),
            None,
            "gate closed"
        );
        assert_eq!(gamepad_poll_interval(true, false, true), None, "not key");
        assert_eq!(gamepad_poll_interval(false, false, false), None);
        assert_eq!(
            gamepad_poll_interval(true, true, false),
            Some(GAMEPAD_DISCOVERY_INTERVAL)
        );
        assert_eq!(
            gamepad_poll_interval(true, true, true),
            Some(GAMEPAD_MIN_INTERVAL)
        );
        assert!(GAMEPAD_DISCOVERY_INTERVAL > GAMEPAD_MIN_INTERVAL);
    }

    #[test]
    fn the_router_s_poll_interval_follows_core_s_gate_the_window_and_the_pads() {
        let mut router = InputRouter::new(Recorder::default(), EngageMode::DESKTOP);
        router.set_window_key(true);
        assert_eq!(router.poll_interval(), None, "no session: no poll");
        router.target().set_flow(true, Some(SESSION));
        assert_eq!(router.poll_interval(), Some(GAMEPAD_DISCOVERY_INTERVAL));
        router.gamepads(t0(), &[pad(1)]);
        assert_eq!(router.poll_interval(), Some(GAMEPAD_MIN_INTERVAL));
        router.set_window_key(false);
        assert_eq!(router.poll_interval(), None, "a window in the background");
        router.set_window_key(true);
        router.target().set_flow(false, Some(SESSION));
        assert_eq!(router.poll_interval(), None, "core's gate closed");
        router.target().set_flow(true, None);
        assert_eq!(
            router.poll_interval(),
            None,
            "open without a session is not playback"
        );
    }

    #[test]
    fn holding_start_on_another_pad_does_not_summon() {
        let now = t0();
        let mut router = released();
        router.gamepads(now, &[pad(1), pad(2)]);
        let start = pressed(2, GamepadButton::Start);
        router.gamepads(ms(now, 10), &[pad(1), start]);
        let routed = router.gamepads(ms(now, 700), &[pad(1), start]);
        assert!(routed.capture.is_none());
    }

    #[test]
    fn a_new_session_announces_its_pads_again() {
        // The next session's host has never seen the pad, so its rest state goes out again.
        let now = t0();
        let mut router = with_pad(1, now);
        router.target().exit_playback();
        drain(&router);
        router.target().set_flow(true, Some(NEXT_SESSION));
        router.gamepads(ms(now, 10), &[pad(1)]);
        assert_eq!(drain(&router), vec![gp(0, &pad(1))]);
    }

    #[test]
    fn a_held_key_is_released_even_after_a_failed_burst_and_a_reattach() {
        // The W sequence (PR #333 review): hold W; the transport drops and the burst is refused;
        // the session reattaches. The host still holds W, so W's key-up is sent, not given to
        // the UI.
        let mut router = captured();
        router.handle(key(VK_W, true, 0));
        router.target().failing.set(true);
        router.target().exit_playback();
        router.sync();
        router.target().failing.set(false);
        router.target().set_flow(true, Some(SESSION));
        router.sync();
        assert_eq!(router.capture_state(), CaptureState::Released);
        drain(&router);
        assert_eq!(
            router.handle(key(VK_W, false, 0)).disposition,
            Disposition::Swallow
        );
        assert_eq!(drain(&router), vec![evdev(17, false)]);
        // Once: the host no longer holds it.
        assert_eq!(
            router.handle(key(VK_W, false, 0)).disposition,
            Disposition::PassToUi
        );
    }

    /// Playing and captured with `press` held on the host, then the session ends locally with the
    /// exit burst refused (the record keeps the press) and the player sits in the library: the
    /// gate is closed, the session is still the record's.
    fn ended_with_a_refused_burst(press: RawInput) -> Router {
        let mut router = captured();
        router.handle(press);
        router.target().failing.set(true);
        router.target().exit_playback();
        router.sync();
        router.target().failing.set(false);
        drain(&router);
        router
    }

    fn holds(router: &Router, release: InputEvent) -> bool {
        router
            .target()
            .with_held(|held| held.releases_a_held_press(&release))
    }

    #[test]
    fn key_ups_after_a_refused_exit_burst_belong_to_the_ui_and_the_record_keeps_the_press() {
        // PR #333 review: W held, the exit burst refused, LoadLibrary, then W down/up. The sink
        // drops the release with the gate closed and never records it, so a swallowed key-up
        // would be swallowed again every time: [PassToUi, Swallow, PassToUi, Swallow, ...].
        let mut router = ended_with_a_refused_burst(key(VK_W, true, 0));
        assert!(holds(&router, evdev(17, false)));
        let mut dispositions = Vec::new();
        for _ in 0..3 {
            dispositions.push(router.handle(key(VK_W, true, 0)).disposition);
            dispositions.push(router.handle(key(VK_W, false, 0)).disposition);
        }
        assert_eq!(dispositions, vec![Disposition::PassToUi; 6]);
        assert!(drain(&router).is_empty());
        assert!(holds(&router, evdev(17, false)), "kept for a reattach");

        // The reattach still releases it, once.
        router.target().set_flow(true, Some(SESSION));
        router.sync();
        assert_eq!(
            router.handle(key(VK_W, false, 0)).disposition,
            Disposition::Swallow
        );
        assert_eq!(drain(&router), vec![evdev(17, false)]);
        assert!(!holds(&router, evdev(17, false)));
    }

    #[test]
    fn a_modifier_up_after_a_refused_exit_burst_belongs_to_the_ui() {
        // The shell drops a swallowed modifier event, so GPUI would never see Shift come up.
        let modifier = |flags| RawInput::ModifierKey {
            platform: MAC,
            keycode: VK_LEFT_SHIFT,
            flags,
        };
        // Left Shift down: the device-side bit (0x02) says which side.
        let down = MACOS_FLAG_SHIFT | 0x02;
        let mut router = ended_with_a_refused_burst(modifier(down));
        let shift = evdev(42, false);
        assert!(holds(&router, shift.clone()));
        for _ in 0..3 {
            assert_eq!(
                router.handle(modifier(down)).disposition,
                Disposition::PassToUi
            );
            assert_eq!(
                router.handle(modifier(0)).disposition,
                Disposition::PassToUi
            );
        }
        assert!(drain(&router).is_empty());
        assert!(holds(&router, shift), "kept for a reattach");
    }

    #[test]
    fn a_button_up_after_a_refused_exit_burst_belongs_to_the_ui() {
        let button = |pressed| RawInput::Button {
            platform: MAC,
            button: 0,
            pressed,
        };
        let mut router = ended_with_a_refused_burst(button(true));
        let left = InputEvent::MouseButton {
            button: BTN_LEFT,
            pressed: false,
        };
        assert!(holds(&router, left.clone()));
        for _ in 0..3 {
            assert_eq!(
                router.handle(button(true)).disposition,
                Disposition::PassToUi
            );
            assert_eq!(
                router.handle(button(false)).disposition,
                Disposition::PassToUi
            );
        }
        assert!(drain(&router).is_empty());
        assert!(holds(&router, left), "kept for a reattach");
    }

    #[test]
    fn a_release_the_burst_already_sent_is_not_sent_twice() {
        let mut router = captured();
        router.handle(key(VK_A, true, 0));
        router.target().exit_playback();
        router.target().set_flow(true, Some(SESSION));
        router.sync();
        assert_eq!(drain(&router), vec![evdev(30, true), evdev(30, false)]);
        assert_eq!(
            router.handle(key(VK_A, false, 0)).disposition,
            Disposition::PassToUi
        );
        assert!(drain(&router).is_empty());
    }

    #[test]
    fn pads_wait_for_rest_after_a_burst_core_ran_on_its_own() {
        // Core's exit path zeroes pads without the router's involvement; the release count
        // tells the router, and the still-held A does not land as a new press.
        let now = t0();
        let mut router = with_pad(1, now);
        let a = pressed(1, GamepadButton::South);
        router.gamepads(ms(now, 10), &[a]);
        router.target().burst();
        assert_eq!(
            drain(&router),
            vec![gp(0, &a), InputEvent::gamepad_zero_state(0)]
        );
        router.gamepads(ms(now, 20), &[a]);
        assert!(drain(&router).is_empty());
        router.gamepads(ms(now, 30), &[pad(1)]);
        router.gamepads(ms(now, 40), &[a]);
        assert_eq!(drain(&router), vec![gp(0, &a)]);
    }
}
