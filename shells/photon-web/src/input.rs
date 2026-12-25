//! Game input in the browser: core's router (photon's `game_input::GameInput`) fed from the
//! page's keyboard, mouse and wheel events, with the browser's pointer lock.
//!
//! `web/media.js` listens on `window` in the capture phase, ahead of the canvas, and hands each
//! event to [`photon_input`] on the page's thread. The router answers whether it went to the game
//! (`Swallow`: the page stops it there, so GPUI never sees it) or is the UI's. Events are reported
//! as Linux's (`InputPlatform::Linux`): the key is its evdev code (the page maps
//! `KeyboardEvent.code`), the flags are core's Linux modifier bits, the button its `BTN_*` code.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use photon::game_input::{GameInput as RoutedInput, InputSlot, PointerLock};
use photon::model::{GameInput, Rect};
use quasar_client_core::input::{InputPlatform, RawInput, VideoGeometry};
use quasar_client_core::input_capture::{CaptureState, Disposition, EngageMode};
use quasar_client_core::keymap::{linux_flags_after, linux_modifier_flag};
use quasar_client_core::player::InputSink;
use quasar_client_core::timing::{Duration, Instant};
use wasm_bindgen::prelude::wasm_bindgen;

use crate::media::{js_lock_pointer, js_unlock_pointer};

/// The browser's pointer lock, requested on the canvas (`media.js`).
struct BrowserLock;

impl PointerLock for BrowserLock {
    fn lock(&mut self, _center: Option<(f64, f64)>) {
        js_lock_pointer();
    }

    fn unlock(&mut self) {
        js_unlock_pointer();
    }
}

pub struct WebInput {
    slot: InputSlot<InputSink>,
    window_key: Cell<bool>,
    /// Core's Linux modifier bits for the keys held now.
    flags: Cell<u64>,
    attached: RefCell<Option<Rc<dyn Fn()>>>,
}

std::thread_local! {
    static INPUT: RefCell<Option<Rc<WebInput>>> = const { RefCell::new(None) };
}

impl WebInput {
    /// The page's game input; the page's events reach it through [`photon_input`].
    pub fn install() -> Rc<WebInput> {
        let input = Rc::new(WebInput {
            slot: InputSlot::default(),
            window_key: Cell::new(true),
            flags: Cell::new(0),
            attached: RefCell::new(None),
        });
        INPUT.with(|slot| *slot.borrow_mut() = Some(Rc::clone(&input)));
        input
    }

    fn with_input<R>(&self, f: impl FnOnce(&mut RoutedInput<InputSink>) -> R) -> Option<R> {
        self.slot.with_input(f)
    }

    fn attach_input(&self) {
        let window_key = self.window_key.get();
        let built = self.slot.try_attach(Some(()), |sink, ()| {
            Some(RoutedInput::attach_with(
                sink,
                Box::new(BrowserLock),
                EngageMode::DESKTOP,
                window_key,
                None,
            ))
        });
        if matches!(built, Ok(true)) {
            if let Some(attached) = self.attached.borrow().as_ref() {
                attached();
            }
        }
    }

    fn route(&self, raw: RawInput) -> bool {
        self.with_input(|input| input.route(raw) == Disposition::Swallow)
            .unwrap_or(false)
    }
}

/// One page event: `kind` and its numbers. Answers whether the game took it (the page then
/// keeps it from the UI). Page thread only.
///
/// - `key`: `a` evdev code, `b` 1 pressed / 0 released, `c` 1 a repeat
/// - `button`: `a` `BTN_*` code, `b` 1 pressed
/// - `move`: `a`, `b` the pointer's position (CSS pixels, the window's points)
/// - `delta`: `a`, `b` relative motion while the pointer is locked
/// - `wheel`: `a`, `b` the deltas, `c` 1 when in pixels (precise)
/// - `unlocked`: the browser ended the capture (the pointer lock by Escape or focus, or full screen
///   by a route the page did not ask for, #197): reported as pointer-lock loss, and the policy's
///   release lets go of a pointer lock still held
#[wasm_bindgen]
pub fn photon_input(kind: &str, a: f64, b: f64, c: f64) -> bool {
    let Some(input) = INPUT.with(|slot| slot.borrow().clone()) else {
        return false;
    };
    let linux = InputPlatform::Linux;
    match kind {
        "key" => {
            let keycode = a as u32;
            let pressed = b != 0.0;
            if linux_modifier_flag(keycode).is_some() {
                let flags = linux_flags_after(input.flags.get(), keycode, pressed);
                input.flags.set(flags);
                input.route(RawInput::ModifierKey {
                    platform: linux,
                    keycode,
                    flags,
                })
            } else {
                input.route(RawInput::Key {
                    platform: linux,
                    keycode,
                    pressed,
                    repeat: c != 0.0,
                    flags: input.flags.get(),
                })
            }
        }
        "button" => input.route(RawInput::Button {
            platform: linux,
            button: a as i64,
            pressed: b != 0.0,
        }),
        "move" => input.route(RawInput::PointerPosition { x: a, y: b }),
        "delta" => input.route(RawInput::PointerDelta { dx: a, dy: b }),
        "wheel" => input.route(RawInput::Scroll {
            platform: linux,
            dx: a,
            dy: b,
            precise: c != 0.0,
        }),
        "unlocked" => {
            input.with_input(|routed| routed.pointer_lock_lost());
            false
        }
        "blur" => {
            // The page lost focus: nothing stays held on the host.
            input.flags.set(0);
            input.set_window_key(false);
            false
        }
        "focus" => {
            input.set_window_key(true);
            false
        }
        _ => false,
    }
}

impl GameInput for WebInput {
    fn on_attached(&self, attached: Rc<dyn Fn()>) {
        *self.attached.borrow_mut() = Some(attached);
    }

    fn install(&self, sink: InputSink) {
        self.slot.await_window(sink);
        self.attach_input();
    }

    fn detach(&self) {
        js_unlock_pointer();
        self.slot.detach();
    }

    fn video_placed(&self, rect: Rect, scale: f64) {
        self.attach_input();
        self.with_input(|input| {
            let stream = input.geometry().stream;
            input.set_geometry(VideoGeometry {
                x: rect.x,
                y: rect.y,
                width: rect.width,
                height: rect.height,
                stream,
                backing_scale: scale,
            });
        });
    }

    fn set_window_key(&self, key: bool) {
        self.window_key.set(key);
        self.with_input(|input| input.set_window_key(key));
    }

    fn follow_core(&self, stream: Option<(u32, u32)>) {
        self.with_input(|input| {
            let mut geometry = input.geometry();
            geometry.stream = stream;
            input.set_geometry(geometry);
            input.follow_core();
            input.sync();
        });
    }

    fn engage(&self) {
        self.with_input(|input| input.engage());
    }

    fn release(&self) {
        self.with_input(|input| input.release());
    }

    fn summon_hud(&self) {
        self.with_input(|input| input.summon_hud());
    }

    fn set_pads_to_ui(&self, on: bool) {
        self.with_input(|input| input.set_pads_to_ui(on));
    }

    fn take_hud_request(&self) -> bool {
        self.with_input(|input| input.take_hud_request())
            .unwrap_or(false)
    }

    fn take_hint_recall(&self) -> bool {
        self.with_input(|input| input.take_hint_recall())
            .unwrap_or(false)
    }

    fn captured(&self) -> bool {
        self.with_input(|input| input.capture_state() != CaptureState::Released)
            .unwrap_or(false)
    }

    fn poll_interval(&self) -> Option<Duration> {
        self.with_input(|input| input.poll_interval()).flatten()
    }

    /// The browser's pads (the Gamepad API, `photonMedia.gamepads`), read at core's poll rate:
    /// connected pads, which the browser lists once a button is pressed while the page has focus.
    /// Core maps and routes them as every other shell's.
    fn poll_gamepads(&self) -> Option<Duration> {
        self.with_input(|input| {
            input.poll_interval()?;
            input.gamepads(Instant::now(), &browser_pads());
            input.poll_interval()
        })
        .flatten()
    }
}

/// The browser's connected pads (`photonMedia.gamepads`: `[{ index, id, buttons, axes }]`), as
/// core's snapshots, read in the W3C standard order. A pad with no standard layout is read the
/// same way, as the classic client does; the page names it once in the console (#97). A pad's id is stable while it stays connected: its
/// slot in the browser's list and its name, so another pad taking the same slot is another pad.
fn browser_pads() -> Vec<quasar_client_core::input::GamepadSnapshot> {
    let report = crate::media::js_gamepads();
    let Ok(serde_json::Value::Array(pads)) = serde_json::from_str::<serde_json::Value>(&report)
    else {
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
            quasar_client_core::input::GamepadSnapshot::from_w3c_standard(
                pad_id(index, name),
                &numbers(&pad["buttons"]),
                &numbers(&pad["axes"]),
            )
        })
        .collect()
}

/// FNV-1a over the pad's name, with its slot in the low byte.
fn pad_id(index: u32, name: &str) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in name.bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    (hash << 8) | u64::from(index & 0xff)
}
