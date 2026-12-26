//! Game input on Linux: core's router (`game_input::GameInput`) fed from the window's seat
//! ([`WaylandSeat`]: our own `wl_pointer` and `wl_keyboard`, the pointer lock and relative motion),
//! and the pads. The Linux twin of macOS's `Input` (`macos/host.rs`), which it follows call for
//! call; what differs is how events arrive and how GPUI is kept from them.
//!
//! **Dispatch.** The seat's queue is pumped on the main thread by a timer on GPUI's executors
//! (not the frame tick: GPUI draws no frames for video or for a locked pointer): every
//! [`PUMP_CAPTURED`] while a session's game input exists (relative motion reaches nothing else,
//! since GPUI sees none while the pointer is locked), every [`PUMP_RELEASED`] otherwise (nothing
//! is forwarded then; the queue is only kept short). It is also pumped before GPUI acts on an input
//! event ([`Input::engage`], [`Input::keeps_keystroke_from_ui`], [`Input::keeps_mouse_from_ui`]):
//! GPUI's reads fill both queues at once, so the press GPUI is handling is routed first, with the
//! capture state it arrived in. That is what keeps the engaging click (the UI's, as on macOS) from
//! reaching the game.
//!
//! **GPUI's copy.** Wayland gives GPUI the same events. While captured the window host keeps them
//! from the UI: a keystroke interceptor that stops what the router swallowed (so the release
//! chord does not also reach the session's bindings, and a captured Control-Q is the game's, not
//! the app's Quit), and a mouse guard ahead of every other listener (`linux_app.rs`).

use quasar_client_core::timing::{Duration, Instant};
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::{Rc, Weak};

use quasar_client_core::input::{RawInput, VideoGeometry};
use quasar_client_core::input_capture::{CaptureState, Disposition, EngageMode};
use quasar_client_core::player::InputSink;

use super::wayland_input::{SeatEvent, WaylandSeat};
use super::{Gamepads, WaylandClient};
use crate::game_input::{GameInput as RoutedInput, InputSlot, PointerLock, Waiting};
use crate::input_trace::Traced;
#[cfg(feature = "automation")]
use crate::model::platform::{Injected, Synthetic};
use crate::model::{GameInput, Rect};

/// How often the seat's queue is pumped while a session's input exists: 250 Hz, so at most 4 ms is added
/// to a mouse event's way to the game.
pub const PUMP_CAPTURED: Duration = Duration::from_millis(4);
/// How often with no session: nothing is forwarded, the queue is only drained.
pub const PUMP_RELEASED: Duration = Duration::from_millis(50);

/// The window's seat as core's pointer lock.
struct SeatLock(Rc<WaylandSeat>);

impl PointerLock for SeatLock {
    /// Wayland cannot warp the pointer: the lock holds it where it is (on the picture, the click
    /// that engaged was there).
    fn lock(&mut self, _: Option<(f64, f64)>) {
        self.0.lock();
    }

    fn unlock(&mut self) {
        self.0.unlock();
    }
}

/// No seat (an X11 window, a compositor without one): nothing to lock.
struct NoLock;

impl PointerLock for NoLock {
    fn lock(&mut self, _: Option<(f64, f64)>) {}
    fn unlock(&mut self) {}
}

/// Game input on Linux: core's router behind the seat, the pointer lock and the pads.
pub struct Input {
    /// The window's seat, on Wayland; `None` off it (X11: not yet), where only the automation
    /// driver's input and the pads are routed.
    seat: Option<Rc<WaylandSeat>>,
    /// The current runtime's game input, or its sink until it is built (`attach_input`).
    slot: InputSlot<Traced<InputSink>>,
    /// The window is key: input flows only then.
    window_key: Cell<bool>,
    /// What the pad poll reads.
    gamepads: RefCell<Gamepads>,
    /// Redraw the view from outside a GPUI callback (the pump, through game input).
    notify: RefCell<Option<Rc<dyn Fn()>>>,
    /// Start the pad poll once game input is built.
    attached: RefCell<Option<Rc<dyn Fn()>>>,
    /// What the router answered for the key presses and modifier changes pumps routed, per key
    /// code, until GPUI's keystroke interceptor asks about the same key.
    keys: RefCell<KeyDispositions>,
    /// Whether input was captured after the last routed event: a change to captured drops the
    /// "pass to UI" answers still waiting from before ([`KeyDispositions::capture_engaged`]).
    was_captured: Cell<bool>,
    /// The pump's timer task, once started ([`Input::start_pump`]).
    pump: RefCell<Option<gpui::Task<()>>>,
    /// The automation driver's pads: fed with every poll, beside the real ones, until removed.
    #[cfg(feature = "automation")]
    synthetic_pads: RefCell<Vec<quasar_client_core::input::GamepadSnapshot>>,
}

impl Input {
    /// Game input on the window's Wayland client (`None` off Wayland); `window_key`: the window
    /// is key now.
    pub fn new(wayland: Option<Rc<WaylandClient>>, window_key: bool) -> Self {
        let seat = wayland.and_then(|client| match WaylandSeat::new(client) {
            Ok(seat) => Some(Rc::new(seat)),
            Err(error) => {
                crate::log_line!("photon: no game input from the keyboard and mouse: {error}");
                None
            }
        });
        Input {
            seat,
            slot: InputSlot::default(),
            window_key: Cell::new(window_key),
            gamepads: RefCell::new(Gamepads::default()),
            notify: RefCell::new(None),
            attached: RefCell::new(None),
            keys: RefCell::new(KeyDispositions::default()),
            was_captured: Cell::new(false),
            pump: RefCell::new(None),
            #[cfg(feature = "automation")]
            synthetic_pads: RefCell::new(Vec::new()),
        }
    }

    /// Redraw the view from outside a GPUI callback (the pump, through game input).
    pub fn set_notify(&self, notify: Rc<dyn Fn()>) {
        *self.notify.borrow_mut() = Some(notify);
    }

    /// Pump the seat's queue on a timer for as long as this input lives (module docs).
    pub fn start_pump(self: &Rc<Self>, cx: &gpui::App) {
        if self.seat.is_none() {
            return;
        }
        let input: Weak<Input> = Rc::downgrade(self);
        let background = cx.background_executor().clone();
        let task = cx.foreground_executor().spawn(async move {
            loop {
                // A session's game input exists: the fast rate, so the first motion after an
                // engage does not wait out a slow tick.
                let period = match input.upgrade() {
                    Some(input) if input.slot.is_attached() => PUMP_CAPTURED,
                    Some(_) => PUMP_RELEASED,
                    None => break,
                };
                background.timer(period).await;
                match input.upgrade() {
                    Some(input) => input.pump(),
                    None => break,
                }
            }
        });
        *self.pump.borrow_mut() = Some(task);
    }

    /// Route what the seat read since the last pump.
    pub fn pump(&self) {
        let Some(seat) = self.seat.as_ref() else {
            return;
        };
        for event in seat.dispatch() {
            match event {
                SeatEvent::Raw(raw) => {
                    let disposition = self.slot.with_input(|input| input.route(raw));
                    self.keys
                        .borrow_mut()
                        .routed(&raw, disposition, Instant::now());
                    let captured = self.captured();
                    if captured && !self.was_captured.get() {
                        self.keys.borrow_mut().capture_engaged();
                    }
                    self.was_captured.set(captured);
                }
                SeatEvent::LockBroken => {
                    self.slot.with_input(|input| input.pointer_lock_lost());
                }
            }
        }
    }

    /// For GPUI's keystroke interceptor: whether the keystroke it is about to dispatch (GPUI's
    /// `key`) is the game's. The seat's copy of the key is routed first; what the router swallowed
    /// (a key while captured, the release chord, Control-Q) is kept from the UI, what it passed
    /// (anything while released) is not. The answer is the one the router gave that key when a
    /// pump routed it, the interceptor's own or an earlier timer's ([`KeyDispositions`]); a
    /// keystroke the seat has no copy of follows the capture state.
    pub fn keeps_keystroke_from_ui(&self, key: &str) -> bool {
        self.pump();
        let claimed = self.keys.borrow_mut().claim(key, Instant::now());
        match claimed {
            Some(Some(disposition)) => disposition == Disposition::Swallow,
            Some(None) | None => self.captured(),
        }
    }

    /// Whether the keystroke that [`Self::keeps_keystroke_from_ui`] answered for last is GPUI's own
    /// repeat of a key that is held, for `view::install_held_shortcuts`. The seat has no copy of
    /// those. Without a seat (X11) nobody knows, and the answer is no.
    pub fn repeats(&self) -> bool {
        self.keys.borrow().repeats
    }

    /// For the window's mouse guard: whether a mouse event is the game's (input captured), after
    /// routing the seat's copy.
    pub fn keeps_mouse_from_ui(&self) -> bool {
        self.pump();
        self.captured()
    }

    /// Run `f` on the game input, if there is one and nothing else is using it right now.
    pub fn with_input<R>(
        &self,
        f: impl FnOnce(&mut RoutedInput<Traced<InputSink>>) -> R,
    ) -> Option<R> {
        self.slot.with_input(f)
    }

    /// Build game input for the current runtime. Linux needs no window for it (the lock is the
    /// seat's), so it is built at install.
    fn attach_input(&self) {
        let built = self.slot.try_attach(Some(()), |sink, ()| {
            let (lock, mode): (Box<dyn PointerLock>, EngageMode) = match &self.seat {
                Some(seat) if seat.can_lock() => {
                    (Box::new(SeatLock(Rc::clone(seat))), EngageMode::DESKTOP)
                }
                // No lock: capture still engages, with absolute motion over the picture.
                _ => (Box::new(NoLock), EngageMode::NO_POINTER_LOCK),
            };
            Some(RoutedInput::attach_with(
                sink,
                lock,
                mode,
                self.window_key.get(),
                self.notify.borrow().clone(),
            ))
        });
        match built {
            Ok(true) => {
                let attached = self.attached.borrow().clone();
                if let Some(attached) = attached {
                    attached();
                }
            }
            Ok(false) | Err(Waiting::First | Waiting::Again | Waiting::Taken) => {}
        }
    }

    /// The connected pads, and the automation driver's.
    fn pads(&self) -> Vec<quasar_client_core::input::GamepadSnapshot> {
        #[allow(unused_mut)] // only the automation build adds to it
        let mut pads = self.gamepads.borrow_mut().poll();
        #[cfg(feature = "automation")]
        pads.extend(self.synthetic_pads.borrow().iter().copied());
        pads
    }

    /// One pad report now, rather than at the next poll.
    #[cfg(feature = "automation")]
    fn feed_pads(&self) -> Option<Injected> {
        self.with_input(|routed| {
            let pads = self.pads();
            routed.gamepads(Instant::now(), &pads);
            Injected {
                disposition: None,
                capture: routed.capture_state(),
            }
        })
        .or(Some(Injected {
            disposition: None,
            capture: CaptureState::Released,
        }))
    }
}

/// How long a routed press waits for GPUI's keystroke before it is dropped: GPUI dispatches its
/// copy within the same main-thread turn, so anything older is a key GPUI never dispatches.
const UNCLAIMED_FOR: Duration = Duration::from_secs(1);

/// The most routed presses kept waiting for GPUI.
const UNCLAIMED_MAX: usize = 64;

/// `KEY_NUMLOCK`: a plain key to the router, a modifier to GPUI (its keysym is), which sends no
/// keystroke for it.
const KEY_NUMLOCK: u32 = 69;

/// GPUI's lone-modifier keystrokes (a modifier pressed and released alone) and the evdev codes of
/// the modifier each names.
const MODIFIER_KEYSTROKES: [(&str, &[u32]); 4] = [
    ("shift", &[42, 54]),
    ("control", &[29, 97]),
    ("alt", &[56, 100]),
    ("platform", &[125, 126]),
];

/// One press (or modifier change) a pump routed that GPUI has not asked about yet.
#[derive(Debug, Clone, Copy)]
struct Pending {
    code: u32,
    /// A modifier change, or a key GPUI takes for a modifier: never a plain keystroke's.
    modifier: bool,
    disposition: Option<Disposition>,
    at: Instant,
}

/// The router's answers per key code, kept until GPUI's keystroke interceptor asks about the same
/// key. A single "last press" slot misrouted under timer races: a pump on the timer could route a
/// press (the release chord, say) before GPUI dispatched its copy, and the interceptor, finding no
/// answer of its own, fell back to the capture state the chord had just changed; or two presses
/// in one pump kept only the second's answer.
///
/// GPUI's keystroke carries no key code, so presses are matched by order: GPUI dispatches the
/// seat's keys in the order the seat routed them, one keystroke per non-modifier press, and a
/// lone-modifier keystroke for a modifier pressed and released alone. A plain keystroke takes the
/// oldest waiting key press; a modifier keystroke takes its modifier's newest change. A keystroke
/// with no waiting press is GPUI's key repeat when a key GPUI took is still held (the answer that
/// key got), otherwise unknown.
#[derive(Debug, Default)]
struct KeyDispositions {
    pending: VecDeque<Pending>,
    /// The key whose press GPUI last took, while it is held: what GPUI's repeats of it get.
    held: Option<HeldKey>,
    /// The keystroke GPUI asked about last is its repeat of the held key.
    repeats: bool,
}

/// A key press GPUI took, and which is held.
#[derive(Debug)]
struct HeldKey {
    code: u32,
    /// GPUI's name of it.
    name: String,
    disposition: Option<Disposition>,
}

impl KeyDispositions {
    /// A pump routed `raw`, and the router answered `disposition` (`None`: no game input).
    fn routed(&mut self, raw: &RawInput, disposition: Option<Disposition>, now: Instant) {
        self.pending
            .retain(|pending| now.duration_since(pending.at) < UNCLAIMED_FOR);
        let (code, modifier) = match *raw {
            RawInput::Key {
                keycode,
                pressed: true,
                ..
            } => (keycode, keycode == KEY_NUMLOCK),
            RawInput::Key {
                keycode,
                pressed: false,
                ..
            } => {
                if self.held.as_ref().is_some_and(|held| held.code == keycode) {
                    self.held = None;
                }
                return;
            }
            RawInput::ModifierKey { keycode, .. } => (keycode, true),
            _ => return,
        };
        if self.pending.len() >= UNCLAIMED_MAX {
            self.pending.pop_front();
        }
        self.pending.push_back(Pending {
            code,
            modifier,
            disposition,
            at: now,
        });
    }

    /// Capture just engaged: a press routed before it and passed to the UI must not answer a
    /// keystroke GPUI dispatches after it (a captured Control-Q would otherwise take a stale
    /// "pass" and quit). Swallowed answers stay; they are still right.
    fn capture_engaged(&mut self) {
        self.pending
            .retain(|pending| pending.disposition != Some(Disposition::PassToUi));
        if self
            .held
            .as_ref()
            .is_some_and(|held| held.disposition == Some(Disposition::PassToUi))
        {
            self.held = None;
        }
    }

    /// The answer for GPUI's keystroke `key`: `Some(answer)` when a routed press matches it, `None`
    /// when none does.
    fn claim(&mut self, key: &str, now: Instant) -> Option<Option<Disposition>> {
        self.pending
            .retain(|pending| now.duration_since(pending.at) < UNCLAIMED_FOR);
        self.repeats = false;
        if let Some((_, codes)) = MODIFIER_KEYSTROKES.iter().find(|(name, _)| *name == key) {
            let newest = self
                .pending
                .iter()
                .rev()
                .find(|pending| codes.contains(&pending.code))
                .map(|pending| pending.disposition);
            self.pending
                .retain(|pending| !codes.contains(&pending.code));
            return newest;
        }
        match self.pending.iter().position(|pending| !pending.modifier) {
            Some(index) => {
                let pending = self.pending.remove(index).expect("found above");
                self.held = Some(HeldKey {
                    code: pending.code,
                    name: key.to_owned(),
                    disposition: pending.disposition,
                });
                Some(pending.disposition)
            }
            None => {
                let held = self.held.as_ref()?;
                self.repeats = held.name == key;
                Some(held.disposition)
            }
        }
    }
}

impl GameInput for Input {
    fn on_attached(&self, attached: Rc<dyn Fn()>) {
        *self.attached.borrow_mut() = Some(attached);
    }

    fn install(&self, sink: InputSink) {
        self.slot.await_window(Traced::new(sink));
        self.attach_input();
    }

    fn detach(&self) {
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

    /// The click on the picture: its press is routed first (released, so the UI's), then capture.
    fn engage(&self) {
        self.pump();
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

    fn poll_gamepads(&self) -> Option<Duration> {
        self.with_input(|input| {
            input.poll_interval()?;
            let pads = self.pads();
            input.gamepads(Instant::now(), &pads);
            input.poll_interval()
        })
        .flatten()
    }

    /// The automation driver's keyboard, mouse and pad reports, through the router the seat and
    /// the pad poll feed.
    #[cfg(feature = "automation")]
    fn inject(&self, input: Synthetic) -> Option<Injected> {
        match input {
            Synthetic::Raw(raw) => self.with_input(|routed| Injected {
                disposition: Some(routed.route(raw)),
                capture: routed.capture_state(),
            }),
            Synthetic::Gamepad(pad) => {
                {
                    let mut pads = self.synthetic_pads.borrow_mut();
                    pads.retain(|known| known.id != pad.id);
                    pads.push(pad);
                }
                self.feed_pads()
            }
            Synthetic::GamepadRemoved(id) => {
                self.synthetic_pads
                    .borrow_mut()
                    .retain(|known| known.id != id);
                self.feed_pads()
            }
        }
    }

    /// This computer reads controllers for the UI while no session is on screen.
    fn reads_ui_pads(&self) -> bool {
        true
    }

    /// The connected controllers, for the UI only (never routed to the host).
    fn read_ui_pads(&self) -> Vec<quasar_client_core::input::GamepadSnapshot> {
        self.pads()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use quasar_client_core::input::InputPlatform;

    fn key(keycode: u32, pressed: bool) -> RawInput {
        RawInput::Key {
            platform: InputPlatform::Linux,
            keycode,
            pressed,
            repeat: false,
            flags: 0,
        }
    }

    fn modifier(keycode: u32) -> RawInput {
        RawInput::ModifierKey {
            platform: InputPlatform::Linux,
            keycode,
            flags: 0,
        }
    }

    const SWALLOW: Option<Disposition> = Some(Disposition::Swallow);
    const PASS: Option<Disposition> = Some(Disposition::PassToUi);

    #[test]
    fn a_press_a_timer_routed_keeps_its_answer_for_gpuis_keystroke() {
        // The release chord: swallowed, and capture released by it. The interceptor runs after a
        // timer's pump already routed it, and still gets "swallowed", not the new capture state.
        let mut keys = KeyDispositions::default();
        let now = Instant::now();
        keys.routed(&key(44, true), SWALLOW, now);
        assert_eq!(keys.claim("z", now), Some(SWALLOW));
        keys.routed(&key(44, false), SWALLOW, now);
        assert_eq!(
            keys.claim("z", now),
            None,
            "nothing waits and nothing is held"
        );
    }

    #[test]
    fn engaging_capture_drops_the_passed_answers_still_waiting() {
        // Typed into the UI (passed), then a click engaged capture before GPUI claimed the press:
        // GPUI's keystroke must not take the stale "pass". A swallowed press stays.
        let mut keys = KeyDispositions::default();
        let now = Instant::now();
        keys.routed(&key(16, true), PASS, now);
        keys.routed(&key(30, true), SWALLOW, now);
        keys.capture_engaged();
        assert_eq!(keys.claim("a", now), Some(SWALLOW));
        assert_eq!(
            keys.claim("q", now),
            Some(SWALLOW),
            "the held swallowed key repeats"
        );
    }

    #[test]
    fn two_presses_in_one_pump_answer_in_order() {
        let mut keys = KeyDispositions::default();
        let now = Instant::now();
        keys.routed(&key(16, true), SWALLOW, now);
        keys.routed(&key(30, true), PASS, now);
        assert_eq!(keys.claim("q", now), Some(SWALLOW));
        assert_eq!(keys.claim("a", now), Some(PASS));
    }

    #[test]
    fn a_modifier_keystroke_takes_its_modifiers_change_and_leaves_key_presses() {
        let mut keys = KeyDispositions::default();
        let now = Instant::now();
        keys.routed(&modifier(29), SWALLOW, now);
        keys.routed(&key(16, true), SWALLOW, now);
        keys.routed(&key(16, false), SWALLOW, now);
        keys.routed(&modifier(42), PASS, now);
        keys.routed(&modifier(42), PASS, now);
        // Control's change is skipped by the plain keystroke; Shift's tap takes Shift's newest.
        assert_eq!(keys.claim("q", now), Some(SWALLOW));
        assert_eq!(keys.claim("shift", now), Some(PASS));
        assert_eq!(keys.claim("control", now), Some(SWALLOW));
        assert_eq!(keys.claim("alt", now), None);
        // Num Lock is never a plain keystroke's (GPUI sends none for it).
        keys.routed(&key(KEY_NUMLOCK, true), PASS, now);
        keys.routed(&key(30, true), SWALLOW, now);
        assert_eq!(keys.claim("a", now), Some(SWALLOW));
    }

    #[test]
    fn gpuis_repeat_of_a_held_key_gets_that_keys_answer() {
        let mut keys = KeyDispositions::default();
        let now = Instant::now();
        keys.routed(&key(17, true), SWALLOW, now);
        assert_eq!(keys.claim("w", now), Some(SWALLOW));
        assert!(!keys.repeats, "the press");
        assert_eq!(keys.claim("w", now), Some(SWALLOW), "a repeat");
        assert!(keys.repeats);
        keys.routed(&key(30, false), SWALLOW, now);
        assert_eq!(keys.claim("w", now), Some(SWALLOW), "another key's release");
        keys.routed(&key(17, false), SWALLOW, now);
        assert_eq!(keys.claim("w", now), None);
    }

    /// A session's shortcut held down: its press goes to the router and gives the input back, or
    /// was the UI's from the start; GPUI's repeats of it are repeats either way. The next press is
    /// none, also where the seat did not see the release (the window lost the focus), and nor is
    /// another key the seat has no copy of.
    #[test]
    fn a_shortcuts_repeats_are_told_from_its_next_press() {
        for answer in [SWALLOW, PASS] {
            let mut keys = KeyDispositions::default();
            let now = Instant::now();
            for press in [
                "the first",
                "one after a release",
                "one after a release not seen",
            ] {
                keys.routed(&key(16, true), answer, now);
                assert_eq!(keys.claim("q", now), Some(answer));
                assert!(!keys.repeats, "{press} is a press");
                for _ in 0..3 {
                    assert_eq!(keys.claim("q", now), Some(answer));
                    assert!(keys.repeats, "{press}, held");
                }
                // The next press comes straight after a repeat, but for this one.
                if press == "the first" {
                    keys.claim("a", now);
                    assert!(!keys.repeats, "{press}, held: another key");
                    keys.routed(&key(16, false), PASS, now);
                    assert_eq!(keys.claim("q", now), None);
                    assert!(!keys.repeats, "let go");
                }
            }
        }
    }

    #[test]
    fn a_press_gpui_never_dispatches_is_dropped_after_a_while() {
        let mut keys = KeyDispositions::default();
        let then = Instant::now();
        keys.routed(&key(30, true), SWALLOW, then);
        let later = then + UNCLAIMED_FOR;
        keys.routed(&key(31, true), PASS, later);
        assert_eq!(keys.claim("s", later), Some(PASS));
        for _ in 0..UNCLAIMED_MAX + 4 {
            keys.routed(&key(30, true), SWALLOW, later);
        }
        assert_eq!(keys.pending.len(), UNCLAIMED_MAX);
    }
}
