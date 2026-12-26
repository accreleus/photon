//! Game input on Android: core's router (`game_input::GameInput`) fed with what the activity reads
//! of controllers, a hardware keyboard and a mouse, and with touch from the shared model. The host
//! hands every such event to [`Feed::raw`] before GPUI sees it, and GPUI gets what is not taken.
//! Nothing here is Android's, so it is tested on any host.
//!
//! - **Touch** is `apple_mobile::Input`'s: the on-screen pad (`model::touch`) is one more controller
//!   after the connected ones, and direct touch on the picture a trackpad.
//! - **Controllers**: `android_pads` keeps their state, [`Feed::poll_gamepads`] gives core all of
//!   them at the rate core asks for, and core numbers them.
//! - **A keyboard** (`android_keys`) is the game's while input is captured, Escape too, as on a
//!   desktop. Three things of it are not: Back, which the host opens the session's menu with; the
//!   system's keys (volume, power, media), which never get here; and the last key of core's chords,
//!   Z to release and Q for the menu with Control, Alt and Shift held. A captured key with no place
//!   on a keyboard goes nowhere, so that a remote's centre key does not press Enter in the screens.
//!   Released, everything is the screens', and Escape is as Back.
//! - **A mouse**: Android's pointer capture is core's pointer lock ([`PointerCapture`]). Captured,
//!   the mouse sends relative motion and no cursor shows. A click on the picture captures again
//!   after a release ([`Feed::engage_for_click`]).
//! - **A return to the app** gives the session its input back if it had it ([`Feed::returning`]).
//! - **The session's menu** has all of it while it is open, whichever way it was opened, and gives it
//!   back as it closes ([`Feed::pads_to_ui`]).
//! - [`GameInput::captured`] is false, as on iOS: a phone or a tablet shows its HUD over a captured
//!   picture, and no hint of a chord to release it. Only from behind an open menu does it say what is
//!   so: the model then closes the menu, as on a desktop.

use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;
use std::rc::Rc;

use quasar_client_core::input::{GamepadSnapshot, InputPlatform, RawInput, VideoGeometry};
use quasar_client_core::input_capture::{CaptureState, Disposition, InputTarget};
use quasar_client_core::keymap;
use quasar_client_core::player::InputSink;
use quasar_client_core::timing::{Duration, Instant};
use uuid::Uuid;

use super::android_keys::{mouse_button, position, Modifiers, KEYCODE_BACK, KEYCODE_ESCAPE};
use super::android_pads::{connected_gamepads, with_pads, DeviceDescription, Gamepads};
use crate::game_input::{GameInput as RoutedInput, InputSlot, PointerLock};
use crate::input_trace::Traced;
use crate::model::{GameInput, Rect};

/// `InputDevice.SOURCE_MOUSE` and `SOURCE_MOUSE_RELATIVE`.
const SOURCE_MOUSE: u32 = 0x2002;
const SOURCE_MOUSE_RELATIVE: u32 = 0x2_0004;

/// Whether `source` is a mouse's, captured or not.
fn is_mouse(source: u32) -> bool {
    [SOURCE_MOUSE, SOURCE_MOUSE_RELATIVE]
        .iter()
        .any(|mouse| source & mouse == *mouse)
}

/// Whether `raw` is the press of core's release chord: Z with Control, Alt and Shift held, and no Meta.
fn is_release_chord(raw: &RawInput) -> bool {
    const KEY_Z: u32 = 44;
    matches!(raw, RawInput::Key { platform, keycode: KEY_Z, pressed: true, flags, .. } if {
        let held = keymap::modifiers(*platform, *flags);
        held.control && held.alt && held.shift && !held.meta
    })
}

/// `MotionEvent.BUTTON_PRIMARY`.
const PRIMARY_BUTTON: u32 = 1;

/// One event as the activity read it: Android's codes, and lengths in physical pixels.
#[derive(Debug, Clone, PartialEq)]
pub enum Raw<'a> {
    /// An input device appeared or changed.
    Device(DeviceDescription),
    /// The input device with this id is gone.
    DeviceGone(i32),
    /// A joystick motion event: the newest value of each axis.
    PadMotion { device: i32, axes: &'a [(i32, f32)] },
    /// Android took a controller's motion away.
    PadCancel(i32),
    Key {
        device: i32,
        source: u32,
        code: i32,
        /// Its place on the keyboard, or 0 (`android_keys::position`).
        scan: i32,
        pressed: bool,
        repeat: bool,
        meta: i32,
    },
    /// Relative motion of a captured mouse.
    PointerDelta { dx: f32, dy: f32 },
    /// The mouse's cursor moved to a place in the window.
    PointerMoved,
    /// One `MotionEvent.BUTTON_*` of a mouse.
    PointerButton { button: u32, pressed: bool },
    /// A mouse's wheel, in notches, `right` and `up` positive (`AXIS_HSCROLL`, `AXIS_VSCROLL`).
    Scroll { right: f32, up: f32 },
    /// Android gave the window the pointer capture, or took it away.
    PointerCapture(bool),
}

/// Asks Android for the pointer capture (`true`), or gives it up.
type CaptureRequest = Rc<dyn Fn(bool)>;

/// The activity's pointer capture, asked for and given up through a callback into the host. The
/// answer comes later, and Android may take the capture away by itself, so what is wanted and what
/// is held are followed apart.
#[derive(Default)]
struct PointerCapture {
    wanted: Cell<bool>,
    request: RefCell<Option<CaptureRequest>>,
}

impl PointerCapture {
    fn ask(&self, on: bool) {
        let request = self.request.borrow().clone();
        if let Some(request) = request {
            request(on);
        }
    }

    fn want(&self, on: bool) {
        if self.wanted.replace(on) != on {
            self.ask(on);
        }
    }

    /// A mouse was plugged in. Android shows its cursor for it, a capture or not, and hides one only
    /// when a capture begins: under one that is held it would stand over the game.
    fn mouse_came(&self) {
        if self.wanted.get() {
            self.ask(false);
            self.ask(true);
        }
    }

    /// Android's answer. One that is not what is wanted now is asked about again: an answer to an
    /// earlier request, or a capture taken away while the window kept the focus. Losing the focus
    /// needs nothing here, since core gives the capture up then.
    fn changed(&self, held: bool) {
        if held != self.wanted.get() {
            self.ask(self.wanted.get());
        }
    }
}

struct CaptureLock(Rc<PointerCapture>);

impl PointerLock for CaptureLock {
    fn lock(&mut self, _: Option<(f64, f64)>) {
        self.0.want(true);
    }

    fn unlock(&mut self) {
        self.0.want(false);
    }
}

/// Game input on Android.
#[cfg(photon_android)]
pub type Input = Feed<Traced<InputSink>>;

/// Core's router behind Android's events and the shared touch model (module docs). `T` is where
/// what it routes goes: core's sink, or a test's record.
pub struct Feed<T: InputTarget> {
    /// The current runtime's game input. There is always a window here, so a sink is attached at
    /// once.
    slot: InputSlot<T>,
    /// The activity has the input focus: input flows only then.
    window_key: Cell<bool>,
    /// The controllers as the last poll read them: what a change of the on-screen pad is sent with.
    last_poll: RefCell<Vec<GamepadSnapshot>>,
    /// The on-screen pad (`model::touch`), fed with the connected controllers while it shows.
    touch_pad: Cell<Option<GamepadSnapshot>>,
    keyboard: RefCell<Modifiers>,
    capture: Rc<PointerCapture>,
    /// The connected mice, by device id.
    mice: RefCell<BTreeSet<i32>>,
    /// A mouse's primary button is down, and the press was the screens'.
    clicking: Cell<bool>,
    /// The session that had the input when the app lost the focus, and is to have it after the return.
    ///
    /// Core captures by itself once in a session and never again for a focus that comes back, which is a
    /// desktop's rule: there the click that brings the window back is a click on the picture. Here
    /// nothing need be clicked, and a keyboard that was the game's would type into the screens.
    ///
    /// It stays once the input was given back: where the app came back before the worker had let go of
    /// the stream, the gate closes only then, and opens with the rejoin. What ends it is what the
    /// person does ([`Feed::let_go`]) or another session, never a guess from core's state, whose
    /// changes may pass between two publishes.
    returning: Cell<Option<Uuid>>,
    /// The person released the input and has not taken it back since: a return does not either.
    let_go: Cell<bool>,
    /// The menu was asked for, and the model has not taken that up yet, which it does with a frame
    /// ([`Feed::hud_request`]). Leaving the app does not change it: the menu opens after the return.
    summoned: Cell<bool>,
    /// The session's menu is open, and has the input.
    menu_open: Cell<bool>,
    /// Redraw the view (the capture state changed, the HUD was asked for, a controller came).
    notify: RefCell<Option<Rc<dyn Fn()>>>,
    /// Start the model's controller poll once game input is built.
    attached: RefCell<Option<Rc<dyn Fn()>>>,
}

impl<T: InputTarget> Default for Feed<T> {
    fn default() -> Self {
        Feed {
            slot: InputSlot::default(),
            window_key: Cell::new(true),
            last_poll: RefCell::default(),
            touch_pad: Cell::new(None),
            keyboard: RefCell::default(),
            capture: Rc::default(),
            mice: RefCell::default(),
            clicking: Cell::new(false),
            returning: Cell::new(None),
            let_go: Cell::new(false),
            summoned: Cell::new(false),
            menu_open: Cell::new(false),
            notify: RefCell::default(),
            attached: RefCell::default(),
        }
    }
}

impl<T: InputTarget> Feed<T> {
    /// Redraw the view from outside a GPUI callback.
    pub fn set_notify(&self, notify: Rc<dyn Fn()>) {
        *self.notify.borrow_mut() = Some(notify);
    }

    /// How to ask Android for the pointer capture (`true`) and give it up.
    pub fn set_pointer_capture(&self, request: CaptureRequest) {
        *self.capture.request.borrow_mut() = Some(request);
    }

    fn with_input<R>(&self, f: impl FnOnce(&mut RoutedInput<T>) -> R) -> Option<R> {
        self.slot.with_input(f)
    }

    pub(super) fn install_target(&self, target: T) {
        self.slot.await_window(target);
        self.attach();
    }

    fn attach(&self) {
        let built = self.slot.try_attach(Some(()), |target, ()| {
            Some(RoutedInput::attach(
                target,
                Box::new(CaptureLock(Rc::clone(&self.capture))),
                self.window_key.get(),
                self.notify.borrow().clone(),
            ))
        });
        if let Ok(true) = built {
            let attached = self.attached.borrow().clone();
            if let Some(attached) = attached {
                attached();
            }
        }
    }

    /// Whether the keyboard and the mouse are the game's now.
    pub(super) fn game_has_input(&self) -> bool {
        self.with_input(|input| input.capture_state() != CaptureState::Released)
            .unwrap_or(false)
    }

    /// Whether core or the client took `raw`.
    fn route(&self, raw: RawInput) -> bool {
        self.noting_a_summons(|| self.with_input(|input| input.route(raw)))
            == Some(Disposition::Swallow)
    }

    /// One event of the activity's. `true`: it is a controller's or the game's, and neither GPUI
    /// nor the system gets it.
    pub fn raw(&self, raw: Raw<'_>) -> bool {
        match raw {
            Raw::Device(device) => {
                // A device is described again whenever it changes, which a capture does to a mouse.
                if is_mouse(device.sources) && self.mice.borrow_mut().insert(device.device) {
                    self.capture.mouse_came();
                }
                self.controllers_changed(with_pads(|pads| pads.describe(device)))
            }
            Raw::DeviceGone(device) => {
                self.mice.borrow_mut().remove(&device);
                self.controllers_changed(with_pads(|pads| pads.remove(device)))
            }
            Raw::PadMotion { device, axes } => with_pads(|pads| pads.motion(device, axes)),
            Raw::PadCancel(device) => with_pads(|pads| pads.cancel(device)),
            Raw::Key {
                device,
                source,
                code,
                scan,
                pressed,
                repeat,
                meta,
            } => {
                if with_pads(|pads| pads.key(device, code, pressed)) {
                    return true;
                }
                let captured = self.game_has_input();
                // Android makes a Back of a mouse's side button, which the game has as a button
                // already. Either key held down is one press, on any screen: each repeat would open or
                // close the menu again, or go back another page and out of the app.
                // Escape's release always goes on to core, which may still have its press on
                // the host.
                if code == KEYCODE_BACK || (code == KEYCODE_ESCAPE && pressed && !captured) {
                    return (is_mouse(source) && captured) || repeat;
                }
                let raw = position(code, scan)
                    .and_then(|key| self.keyboard.borrow_mut().key(key, pressed, repeat, meta));
                // Known here at once, and not from core's state at the next publish: the gate may have
                // closed by then, which releases too. And core has no use for the chord while the
                // session is still being rejoined, but the person has.
                if raw.is_some_and(|raw| is_release_chord(&raw)) {
                    self.let_go.set(true);
                }
                raw.map_or(captured, |raw| self.route(raw))
            }
            Raw::PointerDelta { dx, dy } => {
                let scale = self
                    .with_input(|input| input.geometry().backing_scale)
                    .filter(|scale| *scale > 0.0)
                    .unwrap_or(1.0);
                self.route(RawInput::PointerDelta {
                    dx: f64::from(dx) / scale,
                    dy: f64::from(dy) / scale,
                })
            }
            // The cursor still shows for the moment between core's lock and Android's capture.
            Raw::PointerMoved => self.game_has_input(),
            Raw::PointerButton { button, pressed } => {
                let taken = mouse_button(button).is_some_and(|button| {
                    self.route(RawInput::Button {
                        platform: InputPlatform::Linux,
                        button,
                        pressed,
                    })
                });
                if button == PRIMARY_BUTTON {
                    self.clicking.set(pressed && !taken);
                }
                taken
            }
            // Core takes Linux's sense, down-positive.
            Raw::Scroll { right, up } => self.route(RawInput::Scroll {
                platform: InputPlatform::Linux,
                dx: f64::from(right),
                dy: 0.0 - f64::from(up),
                precise: false,
            }),
            Raw::PointerCapture(held) => {
                self.capture.changed(held);
                true
            }
        }
    }

    /// The picture was clicked. A mouse's click gives the game its input again, and that click is
    /// the screens', as on a desktop. Whether the game has it now: core may refuse. A tap that gets this far is one the touch layer left
    /// to the screens, and captures nothing (`AppModel::engage_hook`).
    pub fn engage_for_click(&self) -> bool {
        let mouse = self.clicking.replace(false);
        if mouse {
            self.take();
        }
        mouse && self.game_has_input()
    }

    /// The person gives the game the input.
    fn take(&self) {
        self.with_input(|input| input.engage());
        self.note_taken();
    }

    fn note_taken(&self) {
        if self.game_has_input() {
            self.let_go.set(false);
            self.summoned.set(false);
        }
    }

    /// `then`, which may be the key or the held button that asks for the menu: core takes the input for
    /// it, and the model opens it a moment later.
    fn noting_a_summons<R>(&self, then: impl FnOnce() -> R) -> R {
        let had = self.game_has_input();
        let done = then();
        if had && !self.game_has_input() && self.gate_open() {
            self.summoned.set(true);
        }
        done
    }

    fn summon(&self) {
        self.summoned.set(self.gate_open());
        self.with_input(|input| input.summon_hud());
    }

    /// The person takes it from the game.
    fn release_input(&self) {
        self.let_go.set(true);
        self.with_input(|input| input.release());
    }

    /// Core's gate is open: a session plays.
    fn gate_open(&self) -> bool {
        self.with_input(|input| input.router().target().flow().open)
            .unwrap_or(false)
    }

    /// The on-screen pad shows or hides with the list of controllers.
    fn controllers_changed(&self, changed: bool) -> bool {
        let notify = self.notify.borrow().clone();
        if let Some(notify) = notify.filter(|_| changed) {
            notify();
        }
        true
    }

    /// Every connected controller, read now, and kept for what is sent between polls.
    fn pads(&self) -> Vec<GamepadSnapshot> {
        let pads = Gamepads.poll();
        self.last_poll.replace(pads.clone());
        pads
    }

    pub(super) fn poll_at(&self, now: Instant) -> Option<Duration> {
        self.noting_a_summons(|| {
            self.with_input(|input| {
                input.poll_interval()?;
                let pads = self.pads();
                input.gamepads_with_touch(now, &pads, self.touch_pad.get());
                input.poll_interval()
            })
        })
        .flatten()
    }

    fn touch_pad_at(&self, now: Instant, pad: Option<GamepadSnapshot>) {
        self.touch_pad.set(pad);
        self.noting_a_summons(|| {
            self.with_input(|input| {
                if input.poll_interval().is_some() {
                    input.gamepads_with_touch(now, &self.last_poll.borrow(), pad);
                }
            })
        });
    }

    fn window_key(&self, key: bool) {
        if self.window_key.replace(key) && !key {
            self.note_leaving();
        }
        if !key {
            with_pads(|pads| pads.rest());
        }
        self.with_input(|input| input.set_window_key(key));
        self.give_back();
    }

    /// The focus is about to go, and the capture with it. A session whose menu is open had the input too:
    /// closing the menu gives it back, and a stop closes it. One the person had released before the menu
    /// stays released ([`Feed::let_go`]).
    fn note_leaving(&self) {
        if self.game_has_input() || self.menu_open.get() || self.summoned.get() {
            let playing = self.with_input(|input| input.router().target().flow().session);
            self.returning.set(playing.flatten());
        }
        // Else what is still due from the last time stays so: left again during the rejoin.
    }

    /// Give the session its input back if it is due ([`Feed::returning`]): on the return, and whenever
    /// core's state may have moved, since the gate opens only once the session is rejoined.
    fn give_back(&self) {
        let Some(returning) = self.returning.get().filter(|_| self.window_key.get()) else {
            return;
        };
        let Some(flow) = self.with_input(|input| input.router().target().flow()) else {
            return;
        };
        // Core captures for another session by itself, once.
        if flow.session.is_some_and(|now| now != returning) || self.let_go.get() {
            self.returning.set(None);
            return;
        }
        // From an open menu the model gives the input back as it closes.
        let menu = self.menu_open.get() || self.summoned.get();
        if flow.open && flow.session.is_some() && !menu && !self.game_has_input() {
            crate::input_trace::line(format_args!("back in the app: the session had the input"));
            self.with_input(|input| input.engage());
        }
    }

    fn follow(&self, stream: Option<(u32, u32)>) {
        self.with_input(|input| {
            let mut geometry = input.geometry();
            geometry.stream = stream;
            input.set_geometry(geometry);
            input.follow_core();
            input.sync();
        });
        self.note_taken();
        self.give_back();
    }

    /// Whether the menu was asked for since the last call. The model opens it now, or never.
    fn hud_request(&self) -> bool {
        let asked = self
            .with_input(|input| input.take_hud_request())
            .unwrap_or(false);
        if asked {
            self.summoned.set(false);
        }
        asked
    }

    /// The model is told only while its menu is open that the game has the input, which it took from
    /// behind it: by the chord, or by a click on the picture.
    fn took_it_from_the_menu(&self) -> bool {
        self.menu_open.get() && self.game_has_input()
    }

    /// The runtime goes, and what the person did in its sessions means nothing to the next one's.
    fn forget_runtime(&self) {
        self.slot.detach();
        self.returning.set(None);
        for flag in [
            &self.let_go,
            &self.summoned,
            &self.menu_open,
            &self.clicking,
        ] {
            flag.set(false);
        }
    }

    /// The session's menu opened, or closed. In front of a session that plays the model gives the input
    /// back itself where a closing menu is to, and does not where the session was ended from it.
    ///
    /// The menu's own button opens it with no summons, so the keyboard and the mouse are still the
    /// game's then. Taking them is not the person's release ([`Feed::let_go`]).
    fn pads_to_ui(&self, on: bool) {
        self.summoned.set(false);
        if self.menu_open.replace(on) && !on && self.window_key.get() && self.gate_open() {
            self.returning.set(None);
        }
        self.with_input(|input| {
            if on && input.capture_state() != CaptureState::Released {
                input.release();
            }
            input.set_pads_to_ui(on);
        });
    }
}

impl From<InputSink> for Traced<InputSink> {
    fn from(sink: InputSink) -> Self {
        Traced::new(sink)
    }
}

impl<T: InputTarget + From<InputSink>> GameInput for Feed<T> {
    fn on_attached(&self, attached: Rc<dyn Fn()>) {
        *self.attached.borrow_mut() = Some(attached);
    }

    fn install(&self, sink: InputSink) {
        self.install_target(sink.into());
    }

    fn detach(&self) {
        self.forget_runtime();
    }

    fn video_placed(&self, rect: Rect, scale: f64) {
        self.attach();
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
        self.window_key(key);
    }

    fn follow_core(&self, stream: Option<(u32, u32)>) {
        self.follow(stream);
    }

    fn engage(&self) {
        self.take();
    }

    fn release(&self) {
        self.release_input();
    }

    fn captured(&self) -> bool {
        self.took_it_from_the_menu()
    }

    fn poll_interval(&self) -> Option<Duration> {
        self.with_input(|input| input.poll_interval()).flatten()
    }

    fn poll_gamepads(&self) -> Option<Duration> {
        self.poll_at(Instant::now())
    }

    fn physical_pads(&self) -> usize {
        connected_gamepads()
    }

    fn set_touch_pad(&self, pad: Option<GamepadSnapshot>) {
        self.touch_pad_at(Instant::now(), pad);
    }

    fn touch_pointer(&self, raw: &[RawInput]) {
        self.with_input(|input| input.touch_pointer(raw));
        self.note_taken();
    }

    fn summon_hud(&self) {
        self.summon();
    }

    fn set_pads_to_ui(&self, on: bool) {
        self.pads_to_ui(on);
    }

    fn take_hud_request(&self) -> bool {
        self.hud_request()
    }

    fn reads_ui_pads(&self) -> bool {
        true
    }

    fn read_ui_pads(&self) -> Vec<GamepadSnapshot> {
        self.pads()
    }
}

#[cfg(test)]
mod tests {
    use super::super::android_pads::tests::standard;
    use super::super::android_pads::{axis, key};
    use super::*;
    use crate::model::touch::{Control, PadLayout, TouchMouse, MIN_TARGET, TOUCH_PAD_ID};
    use quasar_client_core::input::{GamepadButton, InputEvent};
    use quasar_client_core::input_capture::{
        CaptureEvent, CaptureOutcome, CapturePolicy, HeldInput, InputFlow, GAMEPAD_MIN_INTERVAL,
    };

    /// Core as the router sees it, playing: its capture policy, its record of what the host holds,
    /// and everything sent.
    #[derive(Default)]
    struct Playing {
        policy: RefCell<CapturePolicy>,
        held: RefCell<HeldInput>,
        releases: Cell<u64>,
        /// Core's gate: whether it is open, and for which session.
        gate: Rc<Cell<(bool, Option<Uuid>)>>,
        /// Core turns a capture away (its gate closed meanwhile).
        refuses: Rc<Cell<bool>>,
        /// The release burst does not reach the host, which goes on holding what it held.
        burst_fails: Rc<Cell<bool>>,
        sent: Rc<RefCell<Vec<InputEvent>>>,
    }

    impl InputTarget for Playing {
        fn send(&self, event: &InputEvent) -> Result<(), String> {
            self.held.borrow_mut().observe(event);
            self.sent.borrow_mut().push(event.clone());
            Ok(())
        }

        fn capture(&self, event: CaptureEvent) -> CaptureOutcome {
            let outcome = self.policy.borrow_mut().handle(event, !self.refuses.get());
            if outcome.release_held && !self.burst_fails.get() {
                let burst = self.held.borrow().release_burst();
                for release in burst {
                    self.held.borrow_mut().forget(&release);
                    self.sent.borrow_mut().push(release);
                }
                self.releases.set(self.releases.get() + 1);
            }
            outcome
        }

        fn capture_state(&self) -> CaptureState {
            self.policy.borrow().state()
        }

        fn flow(&self) -> InputFlow {
            let (open, session) = self.gate.get();
            InputFlow {
                open,
                session,
                releases: self.releases.get(),
            }
        }

        fn with_held<R>(&self, read: impl FnOnce(&HeldInput) -> R) -> R {
            read(&self.held.borrow())
        }
    }

    const SESSION: Uuid = Uuid::from_u128(1);

    struct Rig {
        feed: Feed<Playing>,
        sent: Rc<RefCell<Vec<InputEvent>>>,
        gate: Rc<Cell<(bool, Option<Uuid>)>>,
        refuses: Rc<Cell<bool>>,
        burst_fails: Rc<Cell<bool>>,
        /// What was asked of Android's pointer capture.
        asked: Rc<RefCell<Vec<bool>>>,
        redraws: Rc<Cell<usize>>,
        now: Cell<Instant>,
    }

    impl Rig {
        /// A session playing, its input captured, as core does by itself when it starts.
        fn playing() -> Rig {
            let feed = Feed::default();
            let (asked, redraws) = (Rc::<RefCell<Vec<bool>>>::default(), Rc::new(Cell::new(0)));
            let (log, count) = (Rc::clone(&asked), Rc::clone(&redraws));
            feed.set_pointer_capture(Rc::new(move |on| log.borrow_mut().push(on)));
            feed.set_notify(Rc::new(move || count.set(count.get() + 1)));
            let core = Playing::default();
            let (sent, gate) = (Rc::clone(&core.sent), Rc::clone(&core.gate));
            gate.set((true, Some(SESSION)));
            let (refuses, burst_fails) = (Rc::clone(&core.refuses), Rc::clone(&core.burst_fails));
            feed.install_target(core);
            assert!(feed.game_has_input());
            Rig {
                feed,
                sent,
                gate,
                refuses,
                burst_fails,
                asked,
                redraws,
                now: Cell::new(Instant::now()),
            }
        }

        /// Core's gate moves, and the model follows the state that says so. A gate that closes takes
        /// the capture with it (`CapturePolicy::end_playback`).
        fn core(&self, open: bool, session: Option<Uuid>) {
            self.gate(open, session);
            self.feed.follow(None);
        }

        fn gate(&self, open: bool, session: Option<Uuid>) {
            self.gate.set((open, session));
            if !open {
                self.feed
                    .with_input(|input| input.router().target().policy.borrow_mut().end_playback());
            }
        }

        fn release_chord(&self) {
            for (code, meta) in [(113, 0x2000), (57, 0x2010), (59, 0x2050), (54, 0x2050)] {
                self.feed.raw(keyboard(code, true, meta));
            }
            for (code, meta) in [(54, 0x2050), (59, 0x2010), (57, 0x2000), (113, 0)] {
                self.feed.raw(keyboard(code, false, meta));
            }
        }

        fn sent(&self) -> Vec<InputEvent> {
            self.sent.borrow_mut().drain(..).collect()
        }

        /// One poll, past core's rate cap: the number and the held buttons of each state sent.
        fn poll(&self) -> Vec<(u32, Vec<usize>)> {
            self.now.set(self.now.get() + GAMEPAD_MIN_INTERVAL);
            assert!(self.feed.poll_at(self.now.get()).is_some());
            self.sent()
                .into_iter()
                .map(|event| match event {
                    InputEvent::Gamepad { index, buttons, .. } => (
                        index,
                        (0..buttons.len()).filter(|i| buttons[*i] > 0.0).collect(),
                    ),
                    other => panic!("not a controller's: {other:?}"),
                })
                .collect()
        }

        fn number(&self, id: u64) -> Option<u32> {
            self.feed
                .with_input(|input| input.router().gamepad_index(id))
                .flatten()
        }

        fn key(&self, code: i32, pressed: bool) -> bool {
            self.feed.raw(keyboard(code, pressed, 0))
        }

        fn pad_key(&self, device: i32, code: i32, pressed: bool) {
            assert!(self.feed.raw(Raw::Key {
                device,
                source: 0x501,
                code,
                scan: 304,
                pressed,
                repeat: false,
                meta: 0,
            }));
        }
    }

    fn keyboard(code: i32, pressed: bool, meta: i32) -> Raw<'static> {
        Raw::Key {
            device: 40,
            source: 0x101,
            code,
            scan: 0,
            pressed,
            repeat: false,
            meta,
        }
    }

    fn game_key(code: u32, pressed: bool) -> InputEvent {
        InputEvent::Key { code, pressed }
    }

    /// Amendment 80, as core has it: Android's two controllers are 0 and 1, and the one left is 0.
    #[test]
    fn core_numbers_the_controllers() {
        let rig = Rig::playing();
        rig.feed.raw(Raw::Device(standard(11, "first")));
        rig.feed.raw(Raw::Device(standard(12, "second")));
        let ids: Vec<u64> = Gamepads.poll().iter().map(|pad| pad.id).collect();
        assert_eq!(rig.poll(), [(0, vec![]), (1, vec![])], "announced, at rest");
        assert_eq!([rig.number(ids[0]), rig.number(ids[1])], [Some(0), Some(1)]);

        rig.pad_key(12, key::BUTTON_A, true);
        assert_eq!(rig.poll(), [(1, vec![0])]);
        rig.pad_key(11, key::BUTTON_B, true);
        assert_eq!(rig.poll(), [(0, vec![1])]);

        // The first is unplugged, holding B: both numbers rest, and the second plays on as 0.
        rig.feed.raw(Raw::DeviceGone(11));
        assert_eq!(rig.poll(), [(0, vec![]), (1, vec![]), (0, vec![0])]);
        assert_eq!([rig.number(ids[0]), rig.number(ids[1])], [None, Some(0)]);

        // Back under another device id, it is the second controller now (which rests on the host
        // already, so it is its press that shows).
        rig.feed.raw(Raw::Device(standard(13, "first")));
        assert_eq!(rig.poll(), []);
        rig.pad_key(13, key::BUTTON_X, true);
        assert_eq!(rig.poll(), [(1, vec![2])]);
        assert_eq!([rig.number(ids[0]), rig.number(ids[1])], [Some(1), Some(0)]);
    }

    /// The on-screen pad is one more controller, always after the connected ones.
    #[test]
    fn the_on_screen_pad_comes_after_a_controller() {
        let rig = Rig::playing();
        let mut touch = GamepadSnapshot::new(TOUCH_PAD_ID);
        rig.feed.touch_pad_at(rig.now.get(), Some(touch));
        assert_eq!(rig.number(TOUCH_PAD_ID), Some(0));
        rig.sent();
        // A press goes out without waiting for a poll.
        touch.set(GamepadButton::South, 1.0);
        rig.now.set(rig.now.get() + GAMEPAD_MIN_INTERVAL);
        rig.feed.touch_pad_at(rig.now.get(), Some(touch));
        assert_eq!(rig.sent().len(), 1);
        touch.set(GamepadButton::South, 0.0);
        rig.feed.touch_pad_at(rig.now.get(), Some(touch));

        rig.feed.raw(Raw::Device(standard(11, "pad")));
        rig.poll();
        let id = Gamepads.poll()[0].id;
        assert_eq!(
            [rig.number(id), rig.number(TOUCH_PAD_ID)],
            [Some(0), Some(1)]
        );
        rig.feed.touch_pad_at(rig.now.get(), None);
        assert_eq!(rig.number(TOUCH_PAD_ID), None);
    }

    /// The view draws again when the list of controllers changes: the on-screen pad follows it.
    #[test]
    fn a_controller_coming_or_going_redraws() {
        let rig = Rig::playing();
        let before = rig.redraws.get();
        rig.feed.raw(Raw::Device(standard(11, "pad")));
        assert_eq!(rig.redraws.get(), before + 1);
        rig.feed.raw(Raw::Device(standard(11, "pad")));
        rig.feed.raw(Raw::DeviceGone(99));
        assert_eq!(rig.redraws.get(), before + 1);
        rig.feed.raw(Raw::DeviceGone(11));
        assert_eq!(rig.redraws.get(), before + 2);
    }

    #[test]
    fn a_captured_keyboard_is_the_games() {
        let rig = Rig::playing();
        assert!(rig.key(51, true)); // W
        assert!(rig.key(51, false));
        assert_eq!(rig.sent(), [game_key(17, true), game_key(17, false)]);
    }

    /// A French keyboard's A is where a US one has its Q, and that is the key the game gets.
    #[test]
    fn a_captured_key_is_its_place_on_the_keyboard() {
        let rig = Rig::playing();
        assert!(rig.feed.raw(Raw::Key {
            device: 40,
            source: 0x101,
            code: 29,
            scan: 16,
            pressed: true,
            repeat: false,
            meta: 0,
        }));
        assert_eq!(rig.sent(), [game_key(16, true)]);
    }

    /// A remote's centre key would press Enter in the screens behind the game.
    #[test]
    fn a_captured_key_with_no_place_goes_nowhere() {
        const DPAD_CENTER: i32 = 23;
        let rig = Rig::playing();
        assert!(rig.key(DPAD_CENTER, true));
        assert!(rig.key(DPAD_CENTER, false));
        assert_eq!(rig.sent(), []);
        rig.feed.with_input(|input| input.summon_hud());
        assert!(!rig.key(DPAD_CENTER, true));
        assert!(!Feed::<Playing>::default().raw(keyboard(DPAD_CENTER, true, 0)));
    }

    /// Without a session, and with its menu open, the keys are the screens'.
    #[test]
    fn a_released_keyboard_is_the_uis() {
        let idle: Feed<Playing> = Feed::default();
        assert!(!idle.raw(keyboard(51, true, 0)));
        let rig = Rig::playing();
        rig.key(51, true);
        rig.feed.with_input(|input| input.summon_hud());
        assert_eq!(
            rig.sent(),
            [game_key(17, true), game_key(17, false)],
            "the menu lets go of what the game held"
        );
        assert!(!rig.key(51, false));
        assert!(!rig.key(20, true));
        assert_eq!(rig.sent(), []);
    }

    /// Core's chords work from an Android keyboard: Control+Alt+Shift+Z releases.
    #[test]
    fn the_release_chord_releases() {
        let rig = Rig::playing();
        for (code, meta) in [(113, 0x2000), (57, 0x2010), (59, 0x2050)] {
            assert!(rig.feed.raw(keyboard(code, true, meta)));
        }
        assert!(rig.feed.raw(keyboard(54, true, 0x2050)));
        assert!(!rig.feed.game_has_input());
        assert_eq!(*rig.asked.borrow(), [true, false]);
    }

    /// Android shows the cursor of a mouse that is plugged in, and hides it only when a capture
    /// begins.
    #[test]
    fn a_mouse_plugged_into_a_session_has_no_cursor() {
        let mouse = |device: i32, sources: u32| {
            Raw::Device(DeviceDescription {
                sources,
                face_buttons: false,
                axes: Vec::new(),
                ..standard(device, "mouse")
            })
        };
        let rig = Rig::playing();
        let asked = || std::mem::take(&mut *rig.asked.borrow_mut());
        assert_eq!(asked(), [true]);
        rig.feed.raw(mouse(21, SOURCE_MOUSE_RELATIVE));
        assert_eq!(asked(), [false, true], "the capture begins anew");
        // Android's two answers, and the mouse described again, as it is with every capture.
        rig.feed.raw(Raw::PointerCapture(false));
        rig.feed.raw(mouse(21, SOURCE_MOUSE));
        rig.feed.raw(Raw::PointerCapture(true));
        rig.feed.raw(mouse(21, SOURCE_MOUSE_RELATIVE));
        assert_eq!(asked(), [true], "once, and not again and again");
        assert!(rig.feed.game_has_input());
        assert_eq!(rig.sent(), [], "the game notices nothing");
        // Plugged in again, and another beside it.
        rig.feed.raw(Raw::DeviceGone(21));
        rig.feed.raw(mouse(21, SOURCE_MOUSE));
        rig.feed.raw(mouse(22, SOURCE_MOUSE));
        assert_eq!(asked(), [false, true, false, true]);
        // No mouse; and the screens have the cursor.
        rig.feed.raw(Raw::Device(standard(11, "pad")));
        assert!(asked().is_empty());
        rig.feed.with_input(|input| input.summon_hud());
        assert_eq!(asked(), [false]);
        rig.feed.raw(mouse(23, SOURCE_MOUSE));
        assert!(asked().is_empty());
    }

    fn held(code: i32) -> Raw<'static> {
        Raw::Key {
            device: 40,
            source: 0x101,
            code,
            scan: 0,
            pressed: true,
            repeat: true,
            meta: 0,
        }
    }

    /// One long press must not walk from a page to Home and out of the app.
    #[test]
    fn a_held_back_or_escape_is_one_press_with_no_session_too() {
        let feed = Feed::<Playing>::default();
        for code in [KEYCODE_BACK, KEYCODE_ESCAPE] {
            assert!(!feed.raw(keyboard(code, true, 0)), "the screens' own");
            assert!(feed.raw(held(code)), "a repeat of {code} got through");
            assert!(!feed.raw(keyboard(code, false, 0)));
        }
        // An arrow held down goes on moving the focus.
        assert!(!feed.raw(held(20)));
    }

    /// Back is left to the host, which opens the menu, and never reaches the game.
    #[test]
    fn back_is_not_the_games() {
        let rig = Rig::playing();
        assert!(!rig.key(KEYCODE_BACK, true));
        assert!(!rig.key(KEYCODE_BACK, false));
        // Held down it opens the menu once, not over and over.
        assert!(rig.feed.raw(held(KEYCODE_BACK)));
        assert_eq!(rig.sent(), []);
        // What the host does with it: core's summon.
        rig.feed.with_input(|input| input.summon_hud());
        assert!(!rig.feed.game_has_input());
        assert_eq!(
            rig.feed.with_input(|input| input.take_hud_request()),
            Some(true)
        );
    }

    /// Escape is the game's while it has the keyboard, as on a desktop, and as Back otherwise.
    #[test]
    fn escape_is_the_games_while_it_has_the_keyboard() {
        let rig = Rig::playing();
        assert!(rig.key(KEYCODE_ESCAPE, true));
        assert!(rig.feed.raw(held(KEYCODE_ESCAPE)));
        assert!(rig.key(KEYCODE_ESCAPE, false));
        assert_eq!(rig.sent(), [game_key(1, true), game_key(1, false)]);
        assert!(rig.feed.game_has_input());

        rig.feed.with_input(|input| input.release());
        assert!(!rig.key(KEYCODE_ESCAPE, true));
        assert!(rig.feed.raw(held(KEYCODE_ESCAPE)), "one press, one menu");
        assert!(!rig.key(KEYCODE_ESCAPE, false));
        assert_eq!(rig.sent(), []);
    }

    /// The release burst failed with Escape down on the host: the key's release is the one event that
    /// can still lift it, and it goes out though nothing is captured any more.
    #[test]
    fn escapes_release_reaches_a_host_that_still_holds_it() {
        let rig = Rig::playing();
        rig.key(KEYCODE_ESCAPE, true);
        rig.burst_fails.set(true);
        rig.feed.with_input(|input| input.release());
        assert!(!rig.feed.game_has_input());
        assert_eq!(rig.sent(), [game_key(1, true)]);
        assert!(rig.key(KEYCODE_ESCAPE, false));
        assert_eq!(rig.sent(), [game_key(1, false)]);
        // Not held there any more: the screens' again.
        assert!(!rig.key(KEYCODE_ESCAPE, false));
        assert_eq!(rig.sent(), []);
    }

    /// Android sends a Back with a mouse's side button: the game has the button, and no menu opens.
    #[test]
    fn a_mouses_side_button_is_no_back() {
        let rig = Rig::playing();
        let back = |source| Raw::Key {
            device: 40,
            source,
            code: KEYCODE_BACK,
            scan: 158,
            pressed: true,
            repeat: false,
            meta: 0,
        };
        assert!(rig.feed.raw(back(SOURCE_MOUSE)));
        assert!(rig.feed.raw(back(SOURCE_MOUSE_RELATIVE)));
        rig.feed.with_input(|input| input.release());
        assert!(!rig.feed.raw(back(SOURCE_MOUSE)), "Back outside the game");
    }

    #[test]
    fn a_captured_mouse_moves_clicks_and_scrolls_the_game() {
        let rig = Rig::playing();
        rig.feed.with_input(|input| {
            input.set_geometry(VideoGeometry {
                width: 400.0,
                height: 200.0,
                backing_scale: 2.0,
                stream: Some((800, 400)),
                ..VideoGeometry::default()
            });
        });
        assert!(rig.feed.raw(Raw::PointerMoved));
        // Eight pixels of a screen with two to the point, over a picture shown at its own size.
        assert!(rig.feed.raw(Raw::PointerDelta { dx: 8.0, dy: -4.0 }));
        for pressed in [true, false] {
            assert!(rig.feed.raw(Raw::PointerButton { button: 2, pressed }));
        }
        assert!(rig.feed.raw(Raw::Scroll {
            right: 0.0,
            up: 1.0
        }));
        assert_eq!(
            rig.sent(),
            [
                InputEvent::MouseMoveRelative {
                    dx: 8.0,
                    dy: -4.0,
                    seq: None,
                    tc: None
                },
                InputEvent::MouseButton {
                    button: 0x111,
                    pressed: true
                },
                InputEvent::MouseButton {
                    button: 0x111,
                    pressed: false
                },
                // One notch away from the person: up, 120 units, down-positive.
                InputEvent::Scroll {
                    dx: 0.0,
                    dy: -120.0
                },
            ]
        );
    }

    /// Back in the app, the session has the input it had: at once where the stream never went (a
    /// dialog, the notification shade), and once it is rejoined after a stop.
    #[test]
    fn a_return_gives_the_session_its_input_back() {
        for stopped in [false, true] {
            let rig = Rig::playing();
            rig.asked.take();
            rig.feed.window_key(false);
            assert!(!rig.feed.game_has_input());
            rig.feed.follow(None);
            assert!(!rig.feed.game_has_input(), "from behind");
            if stopped {
                rig.core(false, None);
            }
            rig.feed.window_key(true);
            if stopped {
                assert!(!rig.key(51, true), "nothing to play yet");
                rig.core(false, Some(SESSION));
                assert!(!rig.feed.game_has_input());
                rig.core(true, Some(SESSION));
            }
            assert_eq!(rig.asked.take(), [false, true], "the mouse too");
            rig.sent();
            assert!(rig.key(51, true), "stopped: {stopped}");
            assert_eq!(rig.sent(), [game_key(17, true)], "the first key");
        }
    }

    /// Back so soon that the worker has not let go of the stream yet: it does so in front.
    #[test]
    fn a_return_before_the_stream_went_gives_it_back_twice() {
        let rig = Rig::playing();
        rig.feed.window_key(false);
        rig.feed.window_key(true);
        assert!(rig.feed.game_has_input());
        rig.core(false, None);
        rig.core(false, Some(SESSION));
        assert!(!rig.feed.game_has_input());
        rig.core(true, Some(SESSION));
        assert!(rig.feed.game_has_input());
    }

    /// Left again while the session was still being rejoined: it is due all the same.
    #[test]
    fn leaving_during_the_rejoin_does_not_lose_what_is_due() {
        let rig = Rig::playing();
        rig.feed.window_key(false);
        rig.core(false, None);
        rig.feed.window_key(true);
        rig.feed.window_key(false);
        rig.core(true, Some(SESSION));
        assert!(!rig.feed.game_has_input(), "from behind");
        rig.feed.window_key(true);
        assert!(rig.feed.game_has_input());
    }

    /// The menu open over the session: it keeps the input over a dialog. A stop closes the menu, and
    /// the session is back without it and with its input.
    #[test]
    fn an_open_menu_keeps_the_input_until_it_is_gone() {
        let rig = Rig::playing();
        // As the model opens it.
        let open = || {
            rig.feed.summon();
            rig.feed.follow(None);
            assert!(!rig.feed.game_has_input(), "the menu is about to open");
            rig.feed.pads_to_ui(true);
        };
        open();
        rig.feed.window_key(false);
        rig.feed.window_key(true);
        rig.feed.follow(None);
        assert!(!rig.feed.game_has_input(), "the menu is still open");
        // And as it closes it.
        rig.feed.pads_to_ui(false);
        rig.feed.with_input(|input| input.engage());
        rig.feed.follow(None);
        assert!(rig.feed.game_has_input());

        open();
        rig.feed.window_key(false);
        rig.core(false, None);
        rig.feed.pads_to_ui(false);
        rig.feed.window_key(true);
        rig.core(true, Some(SESSION));
        assert!(rig.feed.game_has_input(), "nothing else would give it back");
    }

    /// The menu's chord after a return: a publish before the model has opened the menu gives the input to
    /// nobody.
    #[test]
    fn the_menus_chord_after_a_return_keeps_the_input_from_the_game() {
        let rig = Rig::playing();
        rig.feed.window_key(false);
        rig.feed.window_key(true);
        assert!(rig.feed.game_has_input());
        for (code, meta) in [(113, 0x2000), (57, 0x2010), (59, 0x2050), (45, 0x2050)] {
            rig.feed.raw(keyboard(code, true, meta));
        }
        rig.feed.follow(None);
        assert!(!rig.feed.game_has_input());
        // A dialog before it opened changes nothing.
        rig.feed.window_key(false);
        rig.feed.window_key(true);
        rig.feed.follow(None);
        assert!(!rig.feed.game_has_input(), "the menu is still to open");
        // After a stop the first frame finds no session to open it over, and the input is due.
        rig.feed.window_key(false);
        rig.core(false, None);
        rig.feed.window_key(true);
        assert!(rig.feed.hud_request());
        rig.core(true, Some(SESSION));
        assert!(rig.feed.game_has_input());
    }

    /// Another server: nothing of the last one's sessions is left.
    #[test]
    fn a_detached_runtime_leaves_nothing_behind() {
        let rig = Rig::playing();
        rig.feed.window_key(false);
        rig.feed.window_key(true);
        rig.release_chord();
        rig.feed.raw(Raw::PointerButton {
            button: PRIMARY_BUTTON,
            pressed: true,
        });
        rig.feed.pads_to_ui(true);
        rig.feed.summon();
        let left = || {
            let feed = &rig.feed;
            [
                feed.returning.get().is_some(),
                feed.let_go.get(),
                feed.clicking.get(),
                feed.menu_open.get(),
                feed.summoned.get(),
            ]
        };
        assert_eq!(left(), [true; 5]);
        rig.feed.forget_runtime();
        assert_eq!(left(), [false; 5]);
        assert!(!rig.feed.slot.is_attached());
    }

    /// Ended from its menu, after a dialog over it: the menu goes before core has heard of the stop, and
    /// the session that is ending gets nothing.
    #[test]
    fn a_session_ended_from_its_menu_gets_no_input() {
        let rig = Rig::playing();
        rig.feed.with_input(|input| input.summon_hud());
        rig.feed.pads_to_ui(true);
        rig.feed.window_key(false);
        rig.feed.window_key(true);
        rig.feed.pads_to_ui(false);
        rig.feed.follow(None);
        assert!(!rig.feed.game_has_input());
    }

    /// Released with the chord, then the menu, then Home: the stop closes the menu, and the input stays
    /// the screens' until the person takes it back.
    #[test]
    fn a_release_before_the_menu_holds_over_a_stop() {
        let rig = Rig::playing();
        rig.release_chord();
        rig.feed.summon();
        rig.feed.pads_to_ui(true);
        rig.feed.window_key(false);
        rig.core(false, None);
        rig.feed.pads_to_ui(false);
        rig.feed.window_key(true);
        rig.core(true, Some(SESSION));
        assert!(!rig.feed.game_has_input());
        rig.feed.take();
        assert!(rig.feed.game_has_input());
    }

    /// Another session than the one that was left: the input it takes by itself it took, or let pass,
    /// while the app was away.
    #[test]
    fn a_return_gives_another_session_nothing() {
        let rig = Rig::playing();
        rig.feed.window_key(false);
        rig.core(false, None);
        rig.core(true, Some(Uuid::from_u128(2)));
        rig.feed.window_key(true);
        rig.feed.follow(None);
        assert!(!rig.feed.game_has_input());
    }

    /// The release chord at every step of a return, with the model following each step of core's or
    /// only the last: the game has the input again only once the person takes it back. And with no
    /// chord it has it at the end of each of these.
    #[test]
    fn a_release_holds_at_every_step_of_a_return() {
        #[derive(Clone, Copy, Debug)]
        enum Step {
            Leave,
            Back,
            Gate(bool, Option<Uuid>),
        }
        use Step::{Back, Gate, Leave};
        let detached = Gate(false, None);
        let rejoining = Gate(false, Some(SESSION));
        let playing = Gate(true, Some(SESSION));
        let orders: [(&str, &[Step]); 6] = [
            ("a dialog", &[Leave, Back]),
            (
                "back after the detach",
                &[Leave, detached, Back, rejoining, playing],
            ),
            (
                "back before it",
                &[Leave, Back, detached, rejoining, playing],
            ),
            (
                "left again during the rejoin",
                &[Leave, detached, Back, rejoining, Leave, Back, playing],
            ),
            (
                "a network drop after it",
                &[Leave, Back, rejoining, playing],
            ),
            (
                "a rejoin, and a network drop after it",
                &[
                    Leave, detached, Back, rejoining, playing, rejoining, playing,
                ],
            ),
        ];
        for (order, steps) in orders {
            for every_publish in [true, false] {
                // After how many steps the chord is pressed; none at all for the last.
                for chord in 0..=steps.len() + 1 {
                    let rig = Rig::playing();
                    let mut in_front = true;
                    let mut pressed = false;
                    for done in 0..=steps.len() {
                        // Nobody types into an app that is away.
                        if done == chord && in_front {
                            rig.release_chord();
                            pressed = true;
                        }
                        match steps.get(done) {
                            Some(Leave) => {
                                in_front = false;
                                rig.feed.window_key(false);
                            }
                            Some(Back) => {
                                in_front = true;
                                rig.feed.window_key(true);
                            }
                            Some(Gate(open, session)) => {
                                rig.gate(*open, *session);
                                // The gate that opens is always followed: nothing is published later.
                                if every_publish || *open {
                                    rig.feed.follow(None);
                                }
                            }
                            None => {}
                        }
                    }
                    rig.feed.follow(None);
                    let what = format!("{order}, chord at {chord}, every publish {every_publish}");
                    assert_eq!(rig.feed.game_has_input(), !pressed, "{what}");
                    // Another dialog changes nothing about it, and the menu opened over it neither.
                    rig.feed.window_key(false);
                    rig.feed.window_key(true);
                    assert_eq!(rig.feed.game_has_input(), !pressed, "{what}, and a dialog");
                    rig.feed.summon();
                    rig.feed.pads_to_ui(true);
                    rig.feed.window_key(false);
                    rig.core(false, None);
                    rig.feed.pads_to_ui(false);
                    rig.feed.window_key(true);
                    rig.core(true, Some(SESSION));
                    assert_eq!(rig.feed.game_has_input(), !pressed, "{what}, and the menu");
                    // Taken back, it is the game's over the next return as ever.
                    rig.feed.take();
                    rig.feed.window_key(false);
                    rig.feed.window_key(true);
                    assert!(rig.feed.game_has_input(), "{what}, and taken back");
                }
            }
        }
    }

    /// After the release chord a click on the picture captures again. The click is the screens'; the
    /// next is the game's.
    #[test]
    fn a_mouse_click_on_the_picture_captures_again() {
        let rig = Rig::playing();
        let click = |pressed| {
            rig.feed.raw(Raw::PointerButton {
                button: PRIMARY_BUTTON,
                pressed,
            })
        };
        rig.feed.with_input(|input| input.release());
        assert!(!rig.feed.engage_for_click(), "a tap captures nothing");
        assert!(!rig.feed.game_has_input());

        assert!(!click(true));
        assert!(rig.feed.engage_for_click());
        assert!(rig.feed.game_has_input());
        assert!(!click(false));
        assert_eq!(rig.sent(), []);
        assert!(click(true));
        assert!(!rig.feed.engage_for_click(), "that one was the game's");
        assert_eq!(rig.sent().len(), 1);

        // A click elsewhere, finished, is not what a later tap on the picture is.
        rig.feed.with_input(|input| input.release());
        click(true);
        click(false);
        assert!(!rig.feed.engage_for_click());
        rig.feed.raw(Raw::PointerButton {
            button: 2,
            pressed: true,
        });
        assert!(!rig.feed.engage_for_click(), "not with the other button");
    }

    /// Core refuses: the click captured nothing, and the menu it would have closed stays.
    #[test]
    fn a_click_core_refuses_captures_nothing() {
        let rig = Rig::playing();
        rig.feed.with_input(|input| input.release());
        rig.refuses.set(true);
        rig.feed.raw(Raw::PointerButton {
            button: PRIMARY_BUTTON,
            pressed: true,
        });
        assert!(!rig.feed.engage_for_click());
        assert!(!rig.feed.game_has_input());
    }

    #[test]
    fn a_released_mouse_is_the_uis() {
        let rig = Rig::playing();
        rig.feed.with_input(|input| input.summon_hud());
        rig.sent();
        assert!(!rig.feed.raw(Raw::PointerMoved));
        assert!(!rig.feed.raw(Raw::PointerButton {
            button: 1,
            pressed: true
        }));
        assert!(!rig.feed.raw(Raw::Scroll {
            right: 0.0,
            up: 1.0
        }));
        assert_eq!(rig.sent(), []);
    }

    /// Android's pointer capture follows core's lock: asked for when the session starts, given up
    /// when the menu opens, the app loses the focus or the session ends.
    #[test]
    fn the_pointer_capture_follows_the_lock() {
        let rig = Rig::playing();
        assert_eq!(rig.asked.take(), [true]);
        rig.feed.raw(Raw::PointerCapture(true));
        assert!(rig.asked.take().is_empty());

        rig.feed.with_input(|input| input.summon_hud());
        assert_eq!(rig.asked.take(), [false]);
        rig.feed.raw(Raw::PointerCapture(false));
        rig.feed.with_input(|input| input.engage());
        rig.feed.raw(Raw::PointerCapture(true));
        assert_eq!(rig.asked.take(), [true]);

        rig.feed.window_key(false);
        assert_eq!(rig.asked.take(), [false]);
        rig.feed.window_key(true);
        assert_eq!(rig.asked.take(), [true]);
        rig.feed.slot.detach();
        assert_eq!(rig.asked.take(), [false]);
    }

    /// An answer that is not what is wanted any more is put right.
    #[test]
    fn a_late_or_lost_capture_is_asked_about_again() {
        let rig = Rig::playing();
        rig.asked.take();
        rig.feed.raw(Raw::PointerCapture(false));
        assert_eq!(rig.asked.take(), [true], "taken away with the focus kept");
        rig.feed.with_input(|input| input.summon_hud());
        rig.asked.take();
        rig.feed.raw(Raw::PointerCapture(true));
        assert_eq!(rig.asked.take(), [false], "granted after it was given up");
    }

    /// Leaving the app with a button and a stick held: the host gets rest, and coming back sends
    /// nothing that was held before.
    #[test]
    fn leaving_the_app_lets_go_of_the_controllers() {
        let rig = Rig::playing();
        rig.feed.raw(Raw::Device(standard(11, "pad")));
        rig.poll();
        rig.pad_key(11, key::BUTTON_A, true);
        rig.feed.raw(Raw::PadMotion {
            device: 11,
            axes: &[(axis::X, 1.0)],
        });
        assert_eq!(rig.poll(), [(0, vec![0])]);
        rig.feed.window_key(false);
        assert!(matches!(
            rig.sent().as_slice(),
            [InputEvent::Gamepad { index: 0, buttons, .. }] if buttons.iter().all(|v| *v == 0.0)
        ));
        // Android's cancel comes after, with the stick where it was.
        assert!(rig.feed.raw(Raw::PadCancel(11)));
        rig.feed.window_key(true);
        assert_eq!(rig.poll(), []);
        assert_eq!(Gamepads.poll()[0].left_x, 0.0);
        rig.pad_key(11, key::BUTTON_B, true);
        assert_eq!(rig.poll(), [(0, vec![1])], "the pad plays on at once");
    }

    /// Direct touch on the picture is a trackpad through the same router, as on iOS: a drag moves
    /// and a tap clicks.
    #[test]
    fn touch_on_the_picture_moves_and_clicks() {
        let rig = Rig::playing();
        let mut fingers = TouchMouse::default();
        let now = Instant::now();
        let touch = |raw: Vec<RawInput>| {
            rig.feed.with_input(|input| input.touch_pointer(&raw));
        };
        touch(fingers.down(3, 100.0, 100.0, now));
        touch(fingers.moved(3, 140.0, 100.0));
        touch(fingers.up(3, now));
        assert!(matches!(
            rig.sent().as_slice(),
            [InputEvent::MouseMoveRelative { dx, .. }, ..] if *dx > 0.0
        ));
        touch(fingers.down(4, 100.0, 100.0, now));
        touch(fingers.up(4, now));
        assert_eq!(
            rig.sent(),
            [true, false].map(|pressed| InputEvent::MouseButton {
                button: 0x110,
                pressed
            })
        );
    }

    /// The shared layout on Android's own sizes (a Pixel 7 and a 10-inch tablet, both ways up):
    /// every control inside, a whole target, and apart from the others.
    #[test]
    fn the_on_screen_pad_fits_androids_screens() {
        for (width, height) in [
            (914.0, 411.0),
            (411.0, 914.0),
            (1280.0, 800.0),
            (800.0, 1280.0),
        ] {
            let region = Rect {
                x: 0.0,
                y: 24.0,
                width,
                height: height - 48.0,
            };
            let layout = PadLayout::overlay(region);
            assert!(layout.get(Control::Dpad).is_some());
            assert!(layout.get(Control::LeftStick).is_some());
            for placed in &layout.controls {
                let name = format!("{:?} on {width}x{height}", placed.control);
                let bounds = placed.bounds();
                assert!(
                    bounds.width >= MIN_TARGET && bounds.height >= MIN_TARGET,
                    "{name}"
                );
                assert!(
                    bounds.x >= region.x
                        && bounds.y >= region.y
                        && bounds.x + bounds.width <= region.x + region.width
                        && bounds.y + bounds.height <= region.y + region.height,
                    "{name} is outside"
                );
                assert_eq!(
                    layout.hit(placed.cx, placed.cy).map(|hit| hit.control),
                    Some(placed.control),
                    "{name} is under another"
                );
            }
        }
    }
}
