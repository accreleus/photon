//! Input encoding — the `input.md` wire format.
//!
//! Input events travel **client → host** over the WebRTC DataChannel named `input`.
//! The agent-offered channel is **reliable + ordered** by default (the SCTP default
//! retransmission); the original Phase-0 unreliable+unordered config is retained as an
//! agent-side `QUASAR_INPUT_CHANNEL_MODE=legacy` A/B fallback. The same channel carries
//! clock-sync ping/pong for latency measurement (T7).
//!
//! ## Where the boundary is (one statement, here)
//! This module owns the **platform-independent event model and its JSON serialization**, and
//! nothing else. Every *platform → wire* mapping — keycodes, scroll units, and the mouse-button
//! codes below — lives in [`crate::keymap`], in the tested core rather than in each shell, so
//! there is one source of truth a shell cannot get subtly wrong. A shell captures native events
//! (`NSEvent` on macOS, `evdev` on Linux, …) and reports them unconverted as [`RawInput`] and
//! [`GamepadSnapshot`] (defined below); `crate::input_capture::InputRouter` applies every input
//! rule and builds the [`InputEvent`]s; this module turns those into the exact wire JSON the host
//! expects.
//!
//! ## Wire shape (`input.md`)
//! Every message is a JSON object discriminated by a `t` tag:
//!
//! | `t`   | event              | fields                                  |
//! |-------|--------------------|-----------------------------------------|
//! | `mm`  | mouse move (rel.)  | `dx`, `dy` — device px at stream res; optional `seq`, `tc` (input-jitter instrumentation, additive amendment 2026-06) |
//! | `ma`  | mouse move (abs.)  | `x`, `y` — normalized `0.0..1.0`         |
//! | `mb`  | mouse button       | `button` (Linux input code), `pressed`  |
//! | `ms`  | scroll             | `dx`, `dy` — pixel-mode wheel delta (**120 ≈ one detent**) |
//! | `k`   | key                | `code` (Linux evdev), `pressed`         |
//! | `gp`  | gamepad state      | `i`, `buttons` (analog `0.0..1.0`), `axes` |
//! | `ping`| clock-sync ping    | `id`, `tc` (client monotonic ms)         |
//! | `pong`| clock-sync pong    | `id`, `ts` (host wall-clock ms); `tc` echoed only by some hosts |
//!
//! Codes are deliberately raw integers, not enums: the client maps its native key/button
//! codes to **Linux evdev keycodes / `BTN_*` input codes** before constructing the event
//! (`input.md` places that table in "the client"; Photon keeps it in [`crate::keymap`]); the host
//! passes them straight to the compositor.
//!
//! ## `mm` relative-motion design (input-jitter fix, 2026-06)
//! Relative mouse motion is the smooth-input path: the client sends `mm` per-arrival (NOT
//! batched on a render-frame/vsync clock — that couples input flush to rendering cadence
//! and was a documented failure mode), and the host coalesces bursty arrivals into one
//! uinput write per ~1 ms window (Moonlight-derived; see `protocol/input.md` § "Host-side
//! relative-mouse batching"). `dx`/`dy` are `f64` here so the client forwards sub-pixel
//! motion from the OS unchanged — the host's fractional accumulator (`split_integer` on
//! the agent) recovers the long-run sum; per-message `round()` quantizes inconsistently
//! (0.4+0.4+0.4 → 0+0+0) and was a secondary steppiness source. The optional `seq`/`tc`
//! fields are observational input-jitter instrumentation, consumed only when the agent has
//! `QUASAR_INPUT_TRACE=1`; absent fields are ignored (unknown-field-ignoring is a MUST per
//! `input.md`).

use serde::{Deserialize, Serialize};

/// Left mouse button — Linux `BTN_LEFT` (`0x110` = 272). Provided as a convenience for
/// callers building [`InputEvent::MouseButton`]; `input.md` mandates these exact codes.
pub const BTN_LEFT: u32 = 0x110;
/// Right mouse button — Linux `BTN_RIGHT` (`0x111` = 273).
pub const BTN_RIGHT: u32 = 0x111;
/// Middle mouse button — Linux `BTN_MIDDLE` (`0x112` = 274).
pub const BTN_MIDDLE: u32 = 0x112;
/// "Back" side button — Linux `BTN_SIDE` (`0x113` = 275). Mapped from macOS button number 3.
pub const BTN_SIDE: u32 = 0x113;
/// "Forward" side button — Linux `BTN_EXTRA` (`0x114` = 276). Mapped from macOS button number 4.
pub const BTN_EXTRA: u32 = 0x114;
/// Linux `BTN_FORWARD` (`0x115`). Mapped from macOS button number 5.
pub const BTN_FORWARD: u32 = 0x115;
/// Linux `BTN_BACK` (`0x116`). Mapped from macOS button number 6.
pub const BTN_BACK: u32 = 0x116;
/// Linux `BTN_TASK` (`0x117`), the last code in the mouse range. Mapped from macOS button number 7.
pub const BTN_TASK: u32 = 0x117;

/// A platform-independent input event, ready to serialize to the `input.md` wire format.
///
/// Coordinate conventions (`input.md`):
/// - relative motion `dx`/`dy` is device pixels at the streamed resolution;
/// - absolute motion `x`/`y` is normalized `0.0..1.0` across the streamed surface;
/// - scroll `dx`/`dy` is high-resolution wheel units;
/// - mouse `button` uses Linux input codes (see [`BTN_LEFT`] …);
/// - key `code` uses Linux evdev keycodes.
///
/// The `serde` representation is the internally-tagged wire form (`t` discriminant) — see the
/// module docs. The variant **order is contractual for the wire tags, but additive**: new
/// variants (notably [`InputEvent::Gamepad`]) append, never reorder or repurpose an existing
/// `t` value.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "t")]
pub enum InputEvent {
    /// Relative mouse motion (`{"t":"mm","dx":..,"dy":..}`). `dx`/`dy` are `f64` so the
    /// client forwards sub-pixel motion from the OS unchanged; the host accumulates the
    /// fractional remainder and emits only the integer part (see the module docs and
    /// `protocol/input.md` § "Host-side relative-mouse batching"). The optional `seq`/`tc`
    /// fields are input-jitter instrumentation (additive amendment, 2026-06): a sender MAY
    /// attach a per-session monotonic `seq` and a client monotonic-ms `tc` for send/receive
    /// correlation; they are omitted from the wire when `None` and ignored by the host
    /// unless input-trace logging is enabled.
    #[serde(rename = "mm")]
    MouseMoveRelative {
        /// Horizontal delta, device px at stream resolution.
        dx: f64,
        /// Vertical delta, device px at stream resolution.
        dy: f64,
        /// Optional per-session monotonic message counter (wraps allowed), for gap/reorder
        /// detection on the agent side. Omitted from the wire when `None`.
        #[serde(skip_serializing_if = "Option::is_none")]
        #[serde(default)]
        seq: Option<u32>,
        /// Optional client monotonic timestamp in ms (same clock as `ClockSync::Ping::tc`),
        /// for send/receive timing correlation. Omitted from the wire when `None`.
        #[serde(skip_serializing_if = "Option::is_none")]
        #[serde(default)]
        tc: Option<f64>,
    },
    /// Absolute mouse motion, normalized (`{"t":"ma","x":..,"y":..}`).
    #[serde(rename = "ma")]
    MouseMoveAbsolute {
        /// Normalized horizontal position, `0.0..1.0` across the surface.
        x: f64,
        /// Normalized vertical position, `0.0..1.0` across the surface.
        y: f64,
    },
    /// Mouse button up/down (`{"t":"mb","button":..,"pressed":..}`).
    #[serde(rename = "mb")]
    MouseButton {
        /// Linux input code ([`BTN_LEFT`] / [`BTN_RIGHT`] / [`BTN_MIDDLE`]).
        button: u32,
        /// `true` = pressed, `false` = released.
        pressed: bool,
    },
    /// Scroll wheel (`{"t":"ms","dx":..,"dy":..}`).
    ///
    /// `dx`/`dy` are the browser's **pixel-mode `WheelEvent` delta**: CSS pixels, which the host
    /// writes to `REL_WHEEL_HI_RES` verbatim and divides by 120 for the coarse `REL_WHEEL`
    /// ("1/120 of a detent"). They are `f64`, not `i32`: trackpads produce fractional deltas, and
    /// quantizing them per-message throws away all sub-unit motion (POL-15). Use
    /// [`crate::keymap::scroll_units_from_macos`] to convert an `NSEvent` delta.
    #[serde(rename = "ms")]
    Scroll {
        /// Horizontal scroll, hi-res wheel units.
        dx: f64,
        /// Vertical scroll, hi-res wheel units.
        dy: f64,
    },
    /// Key up/down (`{"t":"k","code":..,"pressed":..}`).
    #[serde(rename = "k")]
    Key {
        /// Linux evdev keycode (e.g. `30` = `KEY_A`).
        code: u32,
        /// `true` = pressed, `false` = released.
        pressed: bool,
    },
    /// Gamepad state-on-change (`{"t":"gp","i":..,"buttons":[..],"axes":[..]}`).
    ///
    /// Button/axis indexing follows the **W3C Standard Gamepad** layout from the browser Gamepad
    /// API; the host maps it to the virtual pad it presents. The wire field for the pad index is
    /// `i` (matching the contract), exposed in Rust as the clearer `index`.
    ///
    /// `buttons` are `f64`, not `u8`: W3C standard buttons 6 and 7 are the **analog triggers**,
    /// and the host scales them straight into `ABS_Z`/`ABS_RZ` (`v * TRIGGER_MAX`). A `u8`
    /// collapsed every trigger to fully-on or fully-off (POL-14). Digital buttons still send
    /// `0.0`/`1.0`.
    #[serde(rename = "gp")]
    Gamepad {
        /// Gamepad index (`i` on the wire).
        #[serde(rename = "i")]
        index: u32,
        /// Button values (W3C Standard Gamepad order), each `0.0..1.0`. Digital buttons are
        /// `0.0` or `1.0`; the triggers (6, 7) are continuous.
        buttons: Vec<f64>,
        /// Axis values (W3C Standard Gamepad order), each `-1.0..1.0`.
        axes: Vec<f64>,
    },
}

/// The W3C Standard Gamepad button count (17, indices `0..=16`): the width of every `gp` state
/// Photon sends, including the release burst's zero state.
///
/// `protocol/input.md` ("Coordinate + code conventions", Gamepad) indexes buttons by the W3C
/// Standard Gamepad layout, whose button 16 is the guide/home button. The macOS and tvOS Swift
/// shells sent all 17, and the node agent maps index 16 to `BTN_MODE` (per review; the agent is in
/// the quasar repo, not checked here). Because the zero state is this wide, a held guide button is
/// released by the same burst as every other button.
pub const STANDARD_GAMEPAD_BUTTONS: usize = 17;
/// The W3C Standard Gamepad axis count (4: two sticks).
pub const STANDARD_GAMEPAD_AXES: usize = 4;

impl InputEvent {
    /// The all-released, all-centred state for pad `index`.
    ///
    /// Sent when a pad disconnects, when the window loses focus, and on any exit from playback:
    /// a virtual pad the host still believes is holding a trigger keeps the game moving after
    /// the user has stopped touching it (POL-13/POL-14).
    pub fn gamepad_zero_state(index: u32) -> InputEvent {
        InputEvent::Gamepad {
            index,
            buttons: vec![0.0; STANDARD_GAMEPAD_BUTTONS],
            axes: vec![0.0; STANDARD_GAMEPAD_AXES],
        }
    }

    /// Serialize to the `input.md` wire JSON string (one object per DataChannel message).
    pub fn to_wire_json(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string(self)
    }

    /// Parse an inbound `input.md` wire JSON string back into an [`InputEvent`]. Mostly used by
    /// tests and any host-side simulator; the production client only *sends* input.
    pub fn from_wire_json(s: &str) -> Result<Self, serde_json::Error> {
        serde_json::from_str(s)
    }
}

/// Clock-sync ping/pong over the input channel (T7 latency instrument, `input.md`).
///
/// `tc` is the **client's** monotonic clock in milliseconds. `ts` (pong only) is the **host's
/// wall clock** (UNIX ms) — not a monotonic clock, whatever `input.md` says: the shipped agent
/// replies `{"t":"pong","id":id,"ts":host_ts}` from its system clock. Treat `ts` as a coarse
/// offset input, never as a monotonic duration source.
///
/// Round-trip time is measured entirely on the client: `RTT = now_tc - tc_of_the_matching_ping`,
/// which is why the client keeps its own send timestamps and why a pong without `tc` is still
/// useful. `tc` is therefore `Option`: the agent does not echo it, so requiring it made every
/// real pong fail to decode (POL-18).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "t")]
pub enum ClockSync {
    /// Client → host ping (`{"t":"ping","id":..,"tc":..}`).
    #[serde(rename = "ping")]
    Ping {
        /// Correlation id matching a later [`ClockSync::Pong`].
        id: u64,
        /// Client monotonic clock, milliseconds.
        tc: f64,
    },
    /// Host → client pong (`{"t":"pong","id":..,"ts":..}`, optionally echoing `tc`).
    #[serde(rename = "pong")]
    Pong {
        /// Correlation id echoed from the [`ClockSync::Ping`]. This is what matches a pong to its
        /// ping; the client holds the send time itself.
        id: u64,
        /// Client monotonic clock echoed from the ping, when the host echoes it. The shipped
        /// agent does not, so this is normally `None`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tc: Option<f64>,
        /// Host wall clock at pong time, UNIX milliseconds.
        ts: f64,
    },
}

impl ClockSync {
    /// Serialize to the `input.md` clock-sync wire JSON string.
    pub fn to_wire_json(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string(self)
    }

    /// Parse an inbound clock-sync wire JSON string.
    pub fn from_wire_json(s: &str) -> Result<Self, serde_json::Error> {
        serde_json::from_str(s)
    }
}

// --- Raw platform input: what a shell reports, before any rule is applied --------------------
//
// A shell reads native events and reports them here **unconverted**: the platform's own keycode,
// modifier flags and button number, the pointer delta in the units its events arrive in, the
// scroll delta and whether it is precise, and a snapshot of each pad. Every rule that turns them
// into wire events (keycode tables, chords, the mouse model, scaling, gamepad mapping, rate and
// slots) is applied by `crate::input_capture::InputRouter`, so the next platform reports the same
// raw shapes instead of re-implementing the rules.

/// Whose native codes a raw event carries. Each platform's tables live in [`crate::keymap`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputPlatform {
    /// AppKit: `NSEvent.keyCode` (a `kVK_*` virtual keycode), `NSEvent.modifierFlags.rawValue`,
    /// `NSEvent.buttonNumber`, and `scrollingDeltaX/Y` with `hasPreciseScrollingDeltas`.
    Macos,
    /// Wayland (`wl_keyboard`, `wl_pointer`): the key is the evdev code itself (`wl_keyboard.key`;
    /// XKB's keycode is that plus 8), the flags are [`crate::keymap`]'s `LINUX_FLAG_*` bits the
    /// shell keeps from the keys it saw, the button is the evdev `BTN_*` code (`wl_pointer.button`),
    /// and scroll is wheel detents (`axis_value120 / 120`, not precise) or surface pixels (a
    /// touchpad's continuous axis, precise).
    Linux,
}

/// The modifier keys held during an event, without left/right distinction. Decoded from the
/// platform's flags by [`crate::keymap`]; used for chords and client shortcuts, never sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Modifiers {
    pub control: bool,
    pub alt: bool,
    pub shift: bool,
    /// Command on macOS, Super elsewhere.
    pub meta: bool,
}

/// One raw keyboard or mouse event, as the shell read it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum RawInput {
    /// A non-modifier key went down or up (`keyDown` / `keyUp` on macOS).
    Key {
        platform: InputPlatform,
        /// The platform keycode (`NSEvent.keyCode` on macOS).
        keycode: u32,
        pressed: bool,
        /// The platform's auto-repeat flag (`isARepeat`).
        repeat: bool,
        /// The platform's raw modifier flags at the time (`modifierFlags.rawValue`).
        flags: u64,
    },
    /// A modifier key changed (`flagsChanged` on macOS): which key, and the flags after it.
    /// Whether that was a press or a release is decided from the flags by [`crate::keymap`].
    ModifierKey {
        platform: InputPlatform,
        keycode: u32,
        flags: u64,
    },
    /// Relative pointer motion in the shell's pointer units (points on macOS: `NSEvent.deltaX`
    /// and `deltaY`, +y down).
    PointerDelta { dx: f64, dy: f64 },
    /// The pointer's position in the same coordinate space as [`VideoGeometry`]'s box.
    PointerPosition { x: f64, y: f64 },
    /// A mouse button went down or up.
    Button {
        platform: InputPlatform,
        /// The platform's button number (`NSEvent.buttonNumber`: 0 left, 1 right, 2 middle, …).
        button: i64,
        pressed: bool,
    },
    /// A scroll event: the platform's raw deltas (`scrollingDeltaX/Y` on macOS). The sign is
    /// passed through unchanged, as the macOS reference client does (`InputCapture.swift:294-304`).
    Scroll {
        platform: InputPlatform,
        dx: f64,
        dy: f64,
        /// `hasPreciseScrollingDeltas` (trackpad, Magic Mouse) rather than a line-stepped wheel.
        precise: bool,
    },
}

/// Where the stream is shown: what absolute positions are worked out from, and the backing scale
/// relative motion is multiplied by.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct VideoGeometry {
    /// The box the video layer fills, in the shell's pointer units and coordinate space (window
    /// points, top-left origin, on macOS).
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    /// The decoded picture's size in pixels, once the session reports it.
    pub stream: Option<(u32, u32)>,
    /// Device pixels per pointer unit (`NSWindow.backingScaleFactor`): what relative motion is
    /// multiplied by until the stream size is known ([`VideoGeometry::pixels_per_point`]).
    pub backing_scale: f64,
}

impl VideoGeometry {
    fn known_stream(&self) -> Option<(f64, f64)> {
        let (w, h) = self.stream?;
        let usable = w > 0 && h > 0 && self.width > 0.0 && self.height > 0.0;
        usable.then_some((f64::from(w), f64::from(h)))
    }

    /// The rect the picture is drawn in, `(x, y, width, height)`: aspect-fit inside the box
    /// (`kCAGravityResizeAspect` on macOS, `ContentFit::Contain` on Linux), letterboxed or
    /// pillarboxed. The whole box while the stream size is unknown.
    pub fn picture(&self) -> (f64, f64, f64, f64) {
        let Some((sw, sh)) = self.known_stream() else {
            return (self.x, self.y, self.width, self.height);
        };
        let scale = (self.width / sw).min(self.height / sh);
        let (w, h) = (sw * scale, sh * scale);
        (
            self.x + (self.width - w) / 2.0,
            self.y + (self.height - h) / 2.0,
            w,
            h,
        )
    }

    /// Stream pixels per pointer unit of relative motion (#335): once the stream size is known,
    /// the aspect-fit ratio `max(stream / shown box)`, so the remote cursor crosses the picture
    /// at the rate the local one would cross the box (`shells/macos`'s `pointToStreamScale`).
    /// `protocol/input.md` puts `mm` in compositor pixels, which the stream's pixels are. Until
    /// the stream size is known, the backing scale (device pixels per point); 1 when neither is a
    /// usable number.
    ///
    /// PR #312 (ACC-63) moves a compositor transform into `InputSink`, applied only once a shell
    /// reports a view geometry; a shell that does must stop scaling here, or motion is scaled
    /// twice.
    pub fn pixels_per_point(&self) -> f64 {
        if let Some((sw, sh)) = self.known_stream() {
            let ratio = (sw / self.width).max(sh / self.height);
            if ratio.is_finite() && ratio > 0.0 {
                return ratio;
            }
        }
        if self.backing_scale.is_finite() && self.backing_scale > 0.0 {
            self.backing_scale
        } else {
            1.0
        }
    }

    /// A pointer position as the normalised `0.0..=1.0` position over the picture (`ma`), clamped
    /// at the edges so a position in a letterbox bar lands on the nearest picture edge. `None`
    /// while the box has no size.
    pub fn normalize(&self, x: f64, y: f64) -> Option<(f64, f64)> {
        let (px, py, pw, ph) = self.picture();
        if !(pw > 0.0 && ph > 0.0 && x.is_finite() && y.is_finite()) {
            return None;
        }
        Some((
            ((x - px) / pw).clamp(0.0, 1.0),
            ((y - py) / ph).clamp(0.0, 1.0),
        ))
    }
}

/// A gamepad button, in the W3C Standard Gamepad order the wire uses (`input.md`). The value is
/// the index in `gp.buttons`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum GamepadButton {
    /// A on Xbox and GameController, Cross on PlayStation.
    South = 0,
    East = 1,
    West = 2,
    North = 3,
    LeftShoulder = 4,
    RightShoulder = 5,
    /// Analog.
    LeftTrigger = 6,
    /// Analog.
    RightTrigger = 7,
    /// Back / Select / View / Options (`buttonOptions`).
    Back = 8,
    /// Start / Menu (`buttonMenu`).
    Start = 9,
    LeftStick = 10,
    RightStick = 11,
    DpadUp = 12,
    DpadDown = 13,
    DpadLeft = 14,
    DpadRight = 15,
    /// Guide / Home / PS (`buttonHome`), W3C 16.
    Guide = 16,
}

/// One pad's complete state, as the shell read it. Platform-neutral: the shell fills named
/// buttons and the sticks in their natural sense; [`GamepadSnapshot::wire_state`] produces the
/// `gp` arrays.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct GamepadSnapshot {
    /// Stable for as long as the device stays connected (the `GCController` object's address on
    /// macOS). Slot assignment keys on it.
    pub id: u64,
    /// Indexed by [`GamepadButton`]; `0.0..=1.0`.
    pub buttons: [f64; STANDARD_GAMEPAD_BUTTONS],
    /// Sticks, `-1.0..=1.0`, **y up-positive** (pushing the stick up is `+1`), the convention of
    /// GameController and gilrs.
    pub left_x: f64,
    pub left_y: f64,
    pub right_x: f64,
    pub right_y: f64,
}

impl GamepadSnapshot {
    /// A pad at rest.
    pub fn new(id: u64) -> Self {
        GamepadSnapshot {
            id,
            ..Default::default()
        }
    }

    /// Set one button's value.
    pub fn set(&mut self, button: GamepadButton, value: f64) {
        self.buttons[button as usize] = value;
    }

    /// A pad as the W3C Gamepad API reports it with the `"standard"` mapping (the browser
    /// build): `buttons` in [`GamepadButton`]'s order (the W3C's own) and `axes`
    /// `[LX, LY, RX, RY]`, y **down**-positive, turned to this type's up-positive sense. Extra
    /// buttons and axes are ignored, missing ones read as rest.
    pub fn from_w3c_standard(id: u64, buttons: &[f64], axes: &[f64]) -> Self {
        let mut pad = GamepadSnapshot::new(id);
        for (slot, value) in pad.buttons.iter_mut().zip(buttons) {
            *slot = *value;
        }
        let axis = |index: usize| axes.get(index).copied().unwrap_or(0.0);
        pad.left_x = axis(0);
        pad.left_y = -axis(1);
        pad.right_x = axis(2);
        pad.right_y = -axis(3);
        pad
    }

    /// The `gp` arrays: buttons clamped to `0..=1`, axes `[LX, LY, RX, RY]` clamped to `-1..=1`
    /// with y negated to the W3C's down-positive sense. A non-finite value reads as rest. No
    /// deadzone: values go out as the platform reported them, as the macOS client sends them.
    pub fn wire_state(&self) -> (Vec<f64>, Vec<f64>) {
        fn finite(v: f64) -> f64 {
            if v.is_finite() {
                v
            } else {
                0.0
            }
        }
        let buttons = self
            .buttons
            .iter()
            .map(|v| finite(*v).clamp(0.0, 1.0))
            .collect();
        // `+ 0.0` so a negated rest is `0`, never `-0`, on the wire.
        let axis = |v: f64| finite(v).clamp(-1.0, 1.0) + 0.0;
        let axes = vec![
            axis(self.left_x),
            axis(-self.left_y),
            axis(self.right_x),
            axis(-self.right_y),
        ];
        (buttons, axes)
    }
}

/// The browser's connected pads (the Gamepad API, as the browser build's page reports them:
/// `[{ index, id, buttons, axes }]`), read in the W3C standard order. Empty for a report that is
/// not a list.
///
/// `Gamepad.index` is a sparse slot, not the controller's number on the wire: it only goes into
/// the snapshot's id, and [`crate::input_capture::InputRouter`] numbers the pads densely
/// (amendment 80). The id is the slot **and** the name, both stable while a pad stays connected,
/// so either one changing is another controller: a different pad in the same slot, or the same
/// model in a different slot (a second one of a kind, or one plugged in again). Neither inherits
/// the old one's number or its held buttons.
pub fn browser_gamepads(report: &str) -> Vec<GamepadSnapshot> {
    let Ok(serde_json::Value::Array(pads)) = serde_json::from_str(report) else {
        return Vec::new();
    };
    let numbers = |value: &serde_json::Value| -> Vec<f64> {
        value
            .as_array()
            .map(|items| items.iter().map(|v| v.as_f64().unwrap_or(0.0)).collect())
            .unwrap_or_default()
    };
    pads.iter()
        .map(|pad| {
            let index = pad["index"].as_u64().unwrap_or(0) as u32;
            let name = pad["id"].as_str().unwrap_or_default();
            GamepadSnapshot::from_w3c_standard(
                browser_pad_id(index, name),
                &numbers(&pad["buttons"]),
                &numbers(&pad["axes"]),
            )
        })
        .collect()
}

/// FNV-1a over the pad's name, with its slot in the low byte.
fn browser_pad_id(index: u32, name: &str) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in name.bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    (hash << 8) | u64::from(index & 0xff)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    #[test]
    fn a_browser_pad_is_known_by_its_slot_and_its_name() {
        let id = browser_pad_id(1, "Pad A");
        assert_eq!(id, browser_pad_id(1, "Pad A"), "stable while connected");
        assert_ne!(id, browser_pad_id(1, "Pad B"), "another pad in its slot");
        assert_ne!(id, browser_pad_id(0, "Pad A"), "the same model elsewhere");
    }

    #[test]
    fn a_browser_report_that_is_not_a_list_has_no_pads() {
        for report in ["", "null", "{}", "[", "[]"] {
            assert!(browser_gamepads(report).is_empty(), "{report:?}");
        }
    }

    /// The browser build's pads: the W3C standard mapping is this type's button order, and its
    /// down-positive y comes back down-positive on the wire (the host reads W3C axes).
    #[test]
    fn a_w3c_standard_pad_reaches_the_wire_as_the_browser_reported_it() {
        let mut buttons = vec![0.0; 17];
        buttons[0] = 1.0; // A / Cross
        buttons[7] = 0.5; // right trigger, analog
        buttons[12] = 1.0; // d-pad up
        let axes = [0.25, -1.0, 0.0, 0.75];
        let pad = GamepadSnapshot::from_w3c_standard(7, &buttons, &axes);
        assert_eq!(pad.id, 7);
        assert_eq!(pad.buttons[GamepadButton::South as usize], 1.0);
        assert_eq!(pad.buttons[GamepadButton::RightTrigger as usize], 0.5);
        assert_eq!(pad.buttons[GamepadButton::DpadUp as usize], 1.0);
        // Up on the browser's stick (-1, down-positive) is up here (+1).
        assert_eq!(pad.left_y, 1.0);
        let (wire_buttons, wire_axes) = pad.wire_state();
        assert_eq!(&wire_buttons[..17], &buttons[..]);
        assert_eq!(wire_axes, vec![0.25, -1.0, 0.0, 0.75]);
    }

    /// A short report (fewer buttons or axes than the standard) reads as rest where it says
    /// nothing; a longer one is cut to the standard.
    #[test]
    fn a_partial_or_oversized_w3c_report_reads_as_rest_or_is_cut() {
        let short = GamepadSnapshot::from_w3c_standard(1, &[1.0], &[0.5]);
        assert_eq!(short.buttons[0], 1.0);
        assert!(short.buttons[1..].iter().all(|b| *b == 0.0));
        assert_eq!(
            (short.left_x, short.left_y, short.right_x, short.right_y),
            (0.5, 0.0, 0.0, 0.0)
        );
        let long = GamepadSnapshot::from_w3c_standard(1, &[1.0; 40], &[0.0; 9]);
        assert_eq!(long.wire_state().0.len(), STANDARD_GAMEPAD_BUTTONS);
    }

    /// Assert an event serializes to the exact `input.md` field names/values, and round-trips.
    fn assert_wire(ev: InputEvent, expected: Value) {
        let s = ev.to_wire_json().unwrap();
        let got: Value = serde_json::from_str(&s).unwrap();
        assert_eq!(got, expected, "wire JSON mismatch for {ev:?}");
        // Round-trip: decode back to the same event.
        assert_eq!(InputEvent::from_wire_json(&s).unwrap(), ev);
    }

    #[test]
    fn mouse_move_relative_wire() {
        // No seq/tc → omitted from the wire (backwards-compatible Phase-0 shape).
        assert_wire(
            InputEvent::MouseMoveRelative {
                dx: 4.0,
                dy: -2.0,
                seq: None,
                tc: None,
            },
            json!({ "t": "mm", "dx": 4.0, "dy": -2.0 }),
        );
    }

    #[test]
    fn mouse_move_relative_wire_with_instrumentation() {
        // Additive amendment: a sender MAY attach seq + tc for jitter correlation. They are
        // emitted only when Some, and the host ignores them unless QUASAR_INPUT_TRACE=1.
        assert_wire(
            InputEvent::MouseMoveRelative {
                dx: 4.0,
                dy: -2.0,
                seq: Some(17),
                tc: Some(123456.7),
            },
            json!({ "t": "mm", "dx": 4.0, "dy": -2.0, "seq": 17, "tc": 123456.7 }),
        );
    }

    #[test]
    fn mouse_move_relative_wire_parses_absent_seq_tc() {
        // The Phase-0 wire shape (no seq/tc) round-trips into the additive model as None.
        let s = r#"{"t":"mm","dx":4.0,"dy":-2.0}"#;
        assert_eq!(
            InputEvent::from_wire_json(s).unwrap(),
            InputEvent::MouseMoveRelative {
                dx: 4.0,
                dy: -2.0,
                seq: None,
                tc: None
            }
        );
    }

    #[test]
    fn mouse_move_absolute_wire() {
        assert_wire(
            InputEvent::MouseMoveAbsolute { x: 0.51, y: 0.42 },
            json!({ "t": "ma", "x": 0.51, "y": 0.42 }),
        );
    }

    #[test]
    fn mouse_button_wire() {
        // 272 = 0x110 = BTN_LEFT, per input.md.
        assert_wire(
            InputEvent::MouseButton {
                button: BTN_LEFT,
                pressed: true,
            },
            json!({ "t": "mb", "button": 272, "pressed": true }),
        );
        assert_eq!(BTN_LEFT, 272);
        assert_eq!(BTN_RIGHT, 273);
        assert_eq!(BTN_MIDDLE, 274);
    }

    #[test]
    fn scroll_wire() {
        assert_wire(
            InputEvent::Scroll { dx: 0.0, dy: 120.0 },
            json!({ "t": "ms", "dx": 0.0, "dy": 120.0 }),
        );
    }

    #[test]
    fn scroll_carries_sub_unit_motion() {
        // POL-15: an i32 wire type discarded every fractional trackpad delta before it left the
        // client, so smooth scrolling was quantized to nothing at small speeds.
        assert_wire(
            InputEvent::Scroll {
                dx: -0.5,
                dy: 13.75,
            },
            json!({ "t": "ms", "dx": -0.5, "dy": 13.75 }),
        );
    }

    #[test]
    fn key_wire() {
        // 30 = KEY_A, per input.md.
        assert_wire(
            InputEvent::Key {
                code: 30,
                pressed: true,
            },
            json!({ "t": "k", "code": 30, "pressed": true }),
        );
    }

    #[test]
    fn gamepad_wire_uses_short_index_key() {
        // The gamepad variant serializes its index as `i` (contract), not `index`.
        assert_wire(
            InputEvent::Gamepad {
                index: 0,
                buttons: vec![0.0, 1.0, 0.0],
                axes: vec![0.0, -0.3],
            },
            json!({ "t": "gp", "i": 0, "buttons": [0.0, 1.0, 0.0], "axes": [0.0, -0.3] }),
        );
    }

    #[test]
    fn analog_trigger_values_survive_the_wire() {
        // POL-14: W3C buttons 6 and 7 are the analog triggers, and the host scales them into
        // ABS_Z/ABS_RZ. A Vec<u8> collapsed every partial pull to fully-off or fully-on.
        let mut buttons = vec![0.0; STANDARD_GAMEPAD_BUTTONS];
        buttons[6] = 0.42;
        buttons[7] = 0.9;
        let event = InputEvent::Gamepad {
            index: 1,
            buttons,
            axes: vec![0.0; STANDARD_GAMEPAD_AXES],
        };
        let decoded = InputEvent::from_wire_json(&event.to_wire_json().unwrap()).unwrap();
        match decoded {
            InputEvent::Gamepad { buttons, .. } => {
                assert_eq!(buttons[6], 0.42);
                assert_eq!(buttons[7], 0.9);
            }
            other => panic!("expected a gamepad event, got {other:?}"),
        }
    }

    #[test]
    fn the_gamepad_zero_state_releases_every_button_and_axis() {
        match InputEvent::gamepad_zero_state(2) {
            InputEvent::Gamepad {
                index,
                buttons,
                axes,
            } => {
                assert_eq!(index, 2);
                assert_eq!(buttons.len(), STANDARD_GAMEPAD_BUTTONS);
                assert_eq!(buttons.len(), 17, "W3C 0..=16, the guide button included");
                assert_eq!(axes.len(), STANDARD_GAMEPAD_AXES);
                assert!(buttons.iter().all(|value| *value == 0.0));
                assert!(axes.iter().all(|value| *value == 0.0));
            }
            other => panic!("expected a gamepad event, got {other:?}"),
        }
    }

    #[test]
    fn clock_sync_ping_wire() {
        let ping = ClockSync::Ping {
            id: 17,
            tc: 123456.7,
        };
        let s = ping.to_wire_json().unwrap();
        let got: Value = serde_json::from_str(&s).unwrap();
        assert_eq!(got, json!({ "t": "ping", "id": 17, "tc": 123456.7 }));
        assert_eq!(ClockSync::from_wire_json(&s).unwrap(), ping);
    }

    #[test]
    fn clock_sync_pong_wire() {
        let pong = ClockSync::Pong {
            id: 17,
            tc: Some(123456.7),
            ts: 998877.1,
        };
        let s = pong.to_wire_json().unwrap();
        let got: Value = serde_json::from_str(&s).unwrap();
        assert_eq!(
            got,
            json!({ "t": "pong", "id": 17, "tc": 123456.7, "ts": 998877.1 })
        );
        assert_eq!(ClockSync::from_wire_json(&s).unwrap(), pong);
    }

    #[test]
    fn a_real_host_pong_decodes() {
        // POL-18: the shipped agent replies `{"t":"pong","id":id,"ts":host_ts}` with no `tc`.
        // Requiring `tc` made every real pong a decode error, which is why nothing used the type.
        assert_eq!(
            ClockSync::from_wire_json(r#"{"t":"pong","id":9,"ts":1761000000123.0}"#).unwrap(),
            ClockSync::Pong {
                id: 9,
                tc: None,
                ts: 1761000000123.0,
            }
        );
    }

    #[test]
    fn a_pong_without_tc_omits_it_rather_than_sending_null() {
        let s = ClockSync::Pong {
            id: 9,
            tc: None,
            ts: 1.0,
        }
        .to_wire_json()
        .unwrap();
        let got: Value = serde_json::from_str(&s).unwrap();
        assert_eq!(got, json!({ "t": "pong", "id": 9, "ts": 1.0 }));
    }

    #[test]
    fn side_button_codes_match_the_linux_input_codes() {
        assert_eq!(BTN_SIDE, 275);
        assert_eq!(BTN_EXTRA, 276);
    }
}
