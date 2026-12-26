//! Game input for the session: core's [`InputRouter`] plus the two things only a shell can do with
//! its answers, lock the pointer and redraw.
//!
//! Every rule (what is forwarded, the chords, the mouse model, scaling, gamepad slots and rate) is
//! core's (`core/src/input_capture.rs`, "The input router"). This type holds one router per
//! player, applies the pointer lock the capture state calls for, and tells the view when that
//! state changed so the hint and the overlay follow it. Platform-free so the headless tests
//! (`tests/capture.rs`) drive the same code the event monitor does (`macos_input.rs`).

use quasar_client_core::timing::Instant;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

use quasar_client_core::input::{GamepadSnapshot, RawInput, VideoGeometry};
use quasar_client_core::input_capture::{
    CaptureState, Disposition, EngageMode, InputRouter, InputTarget, Routed,
};

/// A runtime's input sink waiting for its view to be in a window. The pointer lock needs the
/// window, and AppKit can lay a view out before it has put it in one, so game input is built on
/// the first layout that finds a window rather than only at install, where a missing window used
/// to leave the session with no game input and no word of it.
pub struct AwaitingWindow<S> {
    sink: Option<S>,
    reported: bool,
}

/// Why [`AwaitingWindow::try_take`] gave nothing back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Waiting {
    /// The first miss: say so, once.
    First,
    /// Still waiting; already said.
    Again,
    /// Already taken.
    Taken,
}

impl<S> AwaitingWindow<S> {
    pub fn new(sink: S) -> Self {
        AwaitingWindow {
            sink: Some(sink),
            reported: false,
        }
    }

    /// Hand the sink over with `window`, the view's window now, once there is one.
    pub fn try_take<W>(&mut self, window: Option<W>) -> Result<(S, W), Waiting> {
        if self.sink.is_none() {
            return Err(Waiting::Taken);
        }
        let Some(window) = window else {
            return Err(if std::mem::replace(&mut self.reported, true) {
                Waiting::Again
            } else {
                Waiting::First
            });
        };
        let sink = self.sink.take().ok_or(Waiting::Taken)?;
        Ok((sink, window))
    }
}

/// The live runtime's game input, or its sink while that waits for a window. One per view; main
/// thread only. A runtime that is replaced or retired loses both through [`InputSlot::detach`]
/// before anything else happens to it (`retiring::retire_live`), so the cursor is given back and
/// nothing routed afterwards can reach that runtime's engine. The next runtime's sink starts a
/// fresh [`GameInput`] here.
pub struct InputSlot<T: InputTarget> {
    input: RefCell<Option<GameInput<T>>>,
    awaiting: RefCell<Option<AwaitingWindow<T>>>,
}

impl<T: InputTarget> Default for InputSlot<T> {
    fn default() -> Self {
        InputSlot {
            input: RefCell::new(None),
            awaiting: RefCell::new(None),
        }
    }
}

impl<T: InputTarget> InputSlot<T> {
    /// Run `f` on the game input, if there is one and nothing else is using it right now.
    pub fn with_input<R>(&self, f: impl FnOnce(&mut GameInput<T>) -> R) -> Option<R> {
        self.input.try_borrow_mut().ok()?.as_mut().map(f)
    }

    /// Whether game input is built.
    pub fn is_attached(&self) -> bool {
        self.input.borrow().is_some()
    }

    /// Whether a sink is waiting for a window.
    pub fn is_awaiting(&self) -> bool {
        self.awaiting.borrow().is_some()
    }

    /// Drop the game input (unlocking the pointer, [`GameInput`]'s `Drop`) and any sink still
    /// waiting for a window. Idempotent.
    pub fn detach(&self) {
        let input = self.input.borrow_mut().take();
        let awaiting = self.awaiting.borrow_mut().take();
        drop(input);
        drop(awaiting);
    }

    /// A new runtime's sink: whatever the slot held before is detached first.
    pub fn await_window(&self, sink: T) {
        self.detach();
        *self.awaiting.borrow_mut() = Some(AwaitingWindow::new(sink));
    }

    /// Build game input from the waiting sink once `window` is there. `build` gets the sink and
    /// the window; `None` from it drops the sink. `Ok(true)` when input was built, `Ok(false)` when
    /// no sink was waiting or `build` declined.
    pub fn try_attach<W>(
        &self,
        window: Option<W>,
        build: impl FnOnce(T, W) -> Option<GameInput<T>>,
    ) -> Result<bool, Waiting> {
        let taken = match self.awaiting.borrow_mut().as_mut() {
            Some(awaiting) => awaiting.try_take(window),
            None => return Ok(false),
        };
        let (sink, window) = taken?;
        self.awaiting.borrow_mut().take();
        let Some(input) = build(sink, window) else {
            return Ok(false);
        };
        *self.input.borrow_mut() = Some(input);
        Ok(true)
    }
}

/// Whether the key press that the UI gets next is a repeat of a key that is held down, for
/// `view::install_held_shortcuts`. For a host whose platform marks repeats and which hears each key
/// just before GPUI does (the Mac's event monitor, the browser page's listener): it tells of every
/// key event it hears, those that the game takes too. The press that a repeat belongs to may have
/// been the game's, or another program's.
#[derive(Debug, Default)]
pub struct KeyRepeats(Cell<bool>);

impl KeyRepeats {
    /// The host heard `raw`. A key that is let go ends its repeats; what is no key changes nothing.
    pub fn heard(&self, raw: &RawInput) {
        if let RawInput::Key {
            pressed, repeat, ..
        } = *raw
        {
            self.key(pressed, repeat);
        }
    }

    /// The host heard a key that has no raw code for the game: only what the UI needs of it.
    pub fn key(&self, pressed: bool, repeat: bool) {
        self.0.set(pressed && repeat);
    }

    pub fn now(&self) -> bool {
        self.0.get()
    }
}

/// Hides and locks the cursor for relative motion, and gives it back.
pub trait PointerLock {
    /// Hide the cursor, park it at `center` (window points, top-left origin) and stop it moving,
    /// so pointer deltas keep arriving with no screen edge in the way.
    fn lock(&mut self, center: Option<(f64, f64)>);
    /// Show and free the cursor.
    fn unlock(&mut self);
}

/// The session's game input. One per player; main thread only.
pub struct GameInput<T: InputTarget> {
    router: InputRouter<T>,
    pointer: Box<dyn PointerLock>,
    locked: bool,
    last_state: CaptureState,
    hud_requested: bool,
    /// The capture chord's modifiers (⌃⌥⇧) were held together while captured since the last
    /// [`GameInput::take_hint_recall`]: the release hint shows again.
    hint_recalled: bool,
    /// ⌃⌥⇧ were all held at the last modifier change: a recall is their going down together,
    /// not every modifier event while they stay held.
    chord_held: bool,
    /// Called after the capture state changes, so the view redraws the hint and overlay.
    on_change: Option<Rc<dyn Fn()>>,
    send_failures: u64,
}

impl<T: InputTarget> GameInput<T> {
    /// macOS can lock the pointer and gives Escape to the game: [`EngageMode::DESKTOP`].
    pub fn new(target: T, pointer: Box<dyn PointerLock>) -> Self {
        GameInput::with_mode(target, pointer, EngageMode::DESKTOP)
    }

    /// With what the platform can do when it engages (`mode`): Linux without the pointer
    /// constraints protocol has no pointer lock ([`EngageMode::NO_POINTER_LOCK`], absolute
    /// motion).
    pub fn with_mode(target: T, pointer: Box<dyn PointerLock>, mode: EngageMode) -> Self {
        GameInput {
            router: InputRouter::new(target, mode),
            pointer,
            locked: false,
            last_state: CaptureState::Released,
            hud_requested: false,
            hint_recalled: false,
            chord_held: false,
            on_change: None,
            send_failures: 0,
        }
    }

    /// Game input for a sink [`AwaitingWindow`] has just handed over. It is built on whichever
    /// layout first finds a window, possibly after core opened its gate, so it reads that gate
    /// at once ([`GameInput::follow_core`]: the session's automatic capture, the pads) instead of
    /// waiting for the next published state.
    pub fn attach(
        target: T,
        pointer: Box<dyn PointerLock>,
        window_key: bool,
        on_change: Option<Rc<dyn Fn()>>,
    ) -> Self {
        GameInput::attach_with(target, pointer, EngageMode::DESKTOP, window_key, on_change)
    }

    /// [`GameInput::attach`] with the platform's engage mode ([`GameInput::with_mode`]).
    pub fn attach_with(
        target: T,
        pointer: Box<dyn PointerLock>,
        mode: EngageMode,
        window_key: bool,
        on_change: Option<Rc<dyn Fn()>>,
    ) -> Self {
        let mut input = GameInput::with_mode(target, pointer, mode);
        input.on_change = on_change;
        input.set_window_key(window_key);
        input.follow_core();
        input
    }

    pub fn router(&self) -> &InputRouter<T> {
        &self.router
    }

    pub fn capture_state(&self) -> CaptureState {
        self.router.capture_state()
    }

    /// One raw keyboard or mouse event from the platform. The answer says whether the local UI
    /// may still see it.
    pub fn route(&mut self, raw: RawInput) -> Disposition {
        // Reaching for the release chord while captured brings its hint back (council round 1:
        // the 3 s hint had no way back). The modifiers still go to the game.
        // Only the change into all three held counts; the HUD being summoned releases capture,
        // so it never recalls the hint over the HUD.
        let (held, recall) = chord_change(self.chord_held, &raw);
        self.chord_held = held;
        if recall && self.router.capture_state() != CaptureState::Released {
            self.hint_recalled = true;
            if let Some(on_change) = &self.on_change {
                on_change();
            }
        }
        let routed = self.router.handle(raw);
        let disposition = self.apply(routed);
        // Only while core's gate is open: outside a session the keys are the person typing into
        // the sign-in form, and a keycode trace of that would be their password.
        if crate::input_trace::enabled() && self.router.target().flow().open {
            crate::input_trace::line(format_args!(
                "raw {raw:?} -> {disposition:?}, capture {:?}",
                self.router.capture_state()
            ));
        }
        disposition
    }

    /// A primary click on the picture.
    pub fn engage(&mut self) {
        crate::input_trace::line(format_args!("engage (click on the picture)"));
        let routed = self.router.engage();
        self.apply(routed);
    }

    /// The deliberate release from somewhere other than the chord (the HUD's capture button).
    pub fn release(&mut self) {
        crate::input_trace::line(format_args!("release (the HUD)"));
        let routed = self.router.release();
        self.apply(routed);
    }

    /// The platform took the pointer lock away on its own (a browser handling Escape, a
    /// compositor breaking a constraint).
    pub fn pointer_lock_lost(&mut self) {
        crate::input_trace::line(format_args!("pointer lock lost"));
        let routed = self.router.pointer_lock_lost();
        self.apply(routed);
    }

    /// The summoned HUD has the pads, or gives them back (`InputRouter::set_pads_to_ui`).
    pub fn set_pads_to_ui(&mut self, on: bool) {
        let routed = self.router.set_pads_to_ui(on);
        self.apply(routed);
    }

    /// Summon the HUD from somewhere other than a key or a pad (the menu, the pilot).
    pub fn summon_hud(&mut self) {
        let routed = self.router.summon_hud();
        self.apply(routed);
    }

    pub fn set_window_key(&mut self, key: bool) {
        let routed = self.router.set_window_key(key);
        self.apply(routed);
    }

    /// Follow core's input gate ([`InputRouter::sync`]): the session's one automatic capture, and
    /// pads waiting for rest after core released them. Call on every published state.
    pub fn follow_core(&mut self) {
        let routed = self.router.sync();
        self.apply(routed);
    }

    pub fn set_geometry(&mut self, geometry: VideoGeometry) {
        if geometry != self.router.geometry() {
            crate::input_trace::line(format_args!("geometry {geometry:?}"));
        }
        self.router.set_geometry(geometry);
    }

    pub fn geometry(&self) -> VideoGeometry {
        self.router.geometry()
    }

    /// Every connected pad, once per poll.
    pub fn gamepads(&mut self, now: Instant, pads: &[GamepadSnapshot]) {
        let routed = self.router.gamepads(now, pads);
        self.apply(routed);
    }

    /// The `physical` pads and the on-screen `touch` pad (phones and tablets, `model::touch`),
    /// once per poll or on a change of the touch pad. A physical controller always holds the
    /// lower slots, so it is pad 0 (whose Start hold summons the HUD, core's rule) whichever was
    /// connected first: core keeps a pad's slot for as long as it stays connected, so a physical
    /// pad that arrives while the touch pad holds a lower slot first takes the touch pad away
    /// (core zeroes it on the host and closes the gap) and the touch pad comes back after it.
    pub fn gamepads_with_touch(
        &mut self,
        now: Instant,
        physical: &[GamepadSnapshot],
        touch: Option<GamepadSnapshot>,
    ) {
        if let Some(touch) = touch {
            let router = &self.router;
            let touch_slot = router.gamepad_index(touch.id);
            let behind = touch_slot.is_some_and(|touch_slot| {
                physical.iter().any(|pad| {
                    router
                        .gamepad_index(pad.id)
                        .is_none_or(|slot| slot > touch_slot)
                })
            });
            if behind {
                self.gamepads(now, physical);
            }
        }
        let mut pads = physical.to_vec();
        pads.extend(touch);
        self.gamepads(now, &pads);
    }

    /// Direct touch on the picture as a trackpad (`model::touch::TouchMouse`), raw pointer events
    /// in macOS's units. Core forwards pointer input only while captured: released (the HUD was
    /// summoned and closed some other way than the model's, or core released it), a finger's
    /// motion or scroll captures again and goes on to the game, and a tap captures without
    /// clicking (that tap was the UI's, as a click on the picture is on macOS).
    pub fn touch_pointer(&mut self, raw: &[RawInput]) {
        for event in raw {
            if self.router.capture_state() == CaptureState::Released {
                match event {
                    RawInput::PointerDelta { .. } | RawInput::Scroll { .. } => self.engage(),
                    RawInput::Button { pressed: true, .. } => {
                        self.engage();
                        continue;
                    }
                    _ => continue,
                }
                if self.router.capture_state() == CaptureState::Released {
                    continue;
                }
            }
            self.route(*event);
        }
    }

    /// How often to poll pads now, or `None` for not at all: core's rule
    /// ([`InputRouter::poll_interval`]).
    pub fn poll_interval(&self) -> Option<quasar_client_core::timing::Duration> {
        self.router.poll_interval()
    }

    /// Whether a chord or the Start hold asked for the HUD since the last call (the model opens
    /// it: `AppModel::take_hud_request`).
    pub fn take_hud_request(&mut self) -> bool {
        std::mem::take(&mut self.hud_requested)
    }

    /// Whether the capture chord's modifiers were held together while captured since the last
    /// call (the model shows the release hint again: `AppModel::follow_capture`).
    pub fn take_hint_recall(&mut self) -> bool {
        std::mem::take(&mut self.hint_recalled)
    }

    /// Make the pointer lock match the capture state, which can also change without a report
    /// from here (core ends playback, the window loses key status). Idempotent.
    pub fn sync(&mut self) {
        let state = self.router.capture_state();
        let want_locked = state == CaptureState::PointerLocked;
        if want_locked != self.locked {
            if want_locked {
                let g = self.router.geometry();
                let center = (g.width > 0.0 && g.height > 0.0)
                    .then(|| (g.x + g.width / 2.0, g.y + g.height / 2.0));
                crate::input_trace::line(format_args!("pointer lock, centre {center:?}"));
                self.pointer.lock(center);
            } else {
                crate::input_trace::line(format_args!("pointer unlock"));
                self.pointer.unlock();
            }
            self.locked = want_locked;
        }
        if state != self.last_state {
            self.last_state = state;
            if let Some(on_change) = &self.on_change {
                on_change();
            }
        }
    }

    fn apply(&mut self, routed: Routed) -> Disposition {
        if routed.capture.is_some_and(|outcome| outcome.open_hud) {
            self.hud_requested = true;
            // A summon while already released changes no capture state, so `sync` would not
            // redraw; the view must, to open the HUD.
            if let Some(on_change) = &self.on_change {
                on_change();
            }
        }
        if let Some(error) = routed.error {
            // A failing engine fails every sample; one line per thousand is enough to see it.
            if self.send_failures.is_multiple_of(1000) {
                crate::log_line!(
                    "photon: input send failed ({} so far): {error}",
                    self.send_failures + 1
                );
            }
            self.send_failures += 1;
        }
        self.sync();
        routed.disposition
    }
}

/// macOS's modifier flags for ⌃, ⌥ and ⇧ (`NSEventModifierFlagControl`, `…Option`, `…Shift`).
#[cfg(test)]
const CHORD_FLAGS: u64 = (1 << 18) | (1 << 19) | (1 << 17);

/// Whether ⌃⌥⇧ are all held after `raw`, from `held` before it, and whether `raw` is the change
/// into that (the release chord's ⌃⌥⇧Z and the summon's ⌃⌥⇧Q modifiers, before the letter): the
/// one event that recalls the hint. A modifier change only (macOS's `flagsChanged`, a Linux
/// modifier key), read through core's flags for its platform; anything else leaves `held` as it
/// was. One of them alone (a game's Shift) is not the chord.
pub fn chord_change(held: bool, raw: &RawInput) -> (bool, bool) {
    match raw {
        RawInput::ModifierKey {
            platform, flags, ..
        } => {
            let modifiers = quasar_client_core::keymap::modifiers(*platform, *flags);
            let now = modifiers.control && modifiers.alt && modifiers.shift;
            (now, now && !held)
        }
        _ => (held, false),
    }
}

impl<T: InputTarget> Drop for GameInput<T> {
    /// Never leave the cursor hidden and stuck behind a player that is gone.
    fn drop(&mut self) {
        if self.locked {
            crate::input_trace::line(format_args!("pointer unlock (game input dropped)"));
            self.pointer.unlock();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use quasar_client_core::timing::Duration;

    /// A repeat is told until the key is let go or another press comes; a modifier and the mouse
    /// change nothing.
    #[test]
    fn the_last_key_event_says_whether_it_repeats() {
        use quasar_client_core::input::InputPlatform;
        let key = |keycode: u32, pressed: bool, repeat: bool| RawInput::Key {
            platform: InputPlatform::Macos,
            keycode,
            pressed,
            repeat,
            flags: CHORD_FLAGS,
        };
        let repeats = KeyRepeats::default();
        assert!(!repeats.now());
        repeats.heard(&key(12, true, false));
        assert!(!repeats.now(), "a press");
        repeats.heard(&key(12, true, true));
        repeats.heard(&RawInput::ModifierKey {
            platform: InputPlatform::Macos,
            keycode: 56,
            flags: 0,
        });
        repeats.heard(&RawInput::PointerDelta { dx: 1.0, dy: 0.0 });
        assert!(repeats.now(), "held");
        repeats.heard(&key(12, true, false));
        assert!(
            !repeats.now(),
            "a press whose release before it was not heard"
        );
        repeats.heard(&key(12, true, true));
        repeats.heard(&key(12, false, false));
        assert!(!repeats.now(), "let go");
        repeats.heard(&key(12, true, true));
        repeats.key(true, false);
        assert!(
            !repeats.now(),
            "a press of a key with no code, the release before it lost"
        );
    }

    /// ⌃⌥⇧ going down together recalls the release hint, once; one of them alone (a game's
    /// Shift), more modifier changes while they stay held, or a key press do not.
    #[test]
    fn the_chords_modifiers_together_recall_the_hint() {
        use quasar_client_core::input::InputPlatform;
        let modifier = |flags: u64| RawInput::ModifierKey {
            platform: InputPlatform::Macos,
            keycode: 56,
            flags,
        };
        // Shift, then Control, then Option: only the last change recalls.
        assert_eq!(chord_change(false, &modifier(1 << 17)), (false, false));
        assert_eq!(
            chord_change(false, &modifier((1 << 17) | (1 << 18))),
            (false, false)
        );
        assert_eq!(chord_change(false, &modifier(CHORD_FLAGS)), (true, true));
        // Held on: ⌘ going down with them is no second recall.
        assert_eq!(
            chord_change(true, &modifier(CHORD_FLAGS | (1 << 20))),
            (true, false)
        );
        // Let go of one, press it again: a new recall.
        assert_eq!(
            chord_change(true, &modifier((1 << 17) | (1 << 18))),
            (false, false)
        );
        assert_eq!(chord_change(false, &modifier(CHORD_FLAGS)), (true, true));
        // A key press keeps what was held and recalls nothing.
        let key = RawInput::Key {
            platform: InputPlatform::Macos,
            keycode: 6,
            pressed: true,
            repeat: false,
            flags: CHORD_FLAGS,
        };
        assert_eq!(chord_change(true, &key), (true, false));
        assert_eq!(chord_change(false, &key), (false, false));
        // Linux: the shell's own flags, through core's.
        use quasar_client_core::keymap::{
            LINUX_FLAG_LEFT_ALT, LINUX_FLAG_LEFT_CONTROL, LINUX_FLAG_RIGHT_SHIFT,
        };
        let linux = |flags: u64| RawInput::ModifierKey {
            platform: InputPlatform::Linux,
            keycode: 54,
            flags,
        };
        assert_eq!(
            chord_change(false, &linux(LINUX_FLAG_LEFT_CONTROL | LINUX_FLAG_LEFT_ALT)),
            (false, false)
        );
        assert_eq!(
            chord_change(
                false,
                &linux(LINUX_FLAG_LEFT_CONTROL | LINUX_FLAG_LEFT_ALT | LINUX_FLAG_RIGHT_SHIFT)
            ),
            (true, true)
        );
    }

    #[test]
    fn input_waits_for_a_window_says_so_once_and_is_built_on_a_later_layout() {
        let mut awaiting = AwaitingWindow::new("sink");
        assert_eq!(awaiting.try_take::<u32>(None), Err(Waiting::First));
        assert_eq!(awaiting.try_take::<u32>(None), Err(Waiting::Again));
        assert_eq!(awaiting.try_take(Some(7u32)), Ok(("sink", 7)));
        assert_eq!(awaiting.try_take(Some(7u32)), Err(Waiting::Taken));
    }

    /// Core with its gate open for one session: the capture policy and the held record, nothing
    /// sent anywhere.
    #[derive(Default)]
    struct OpenGate {
        policy: std::cell::RefCell<quasar_client_core::input_capture::CapturePolicy>,
        held: quasar_client_core::input_capture::HeldInput,
    }

    impl InputTarget for OpenGate {
        fn send(&self, _: &quasar_client_core::input::InputEvent) -> Result<(), String> {
            Ok(())
        }

        fn capture(
            &self,
            event: quasar_client_core::input_capture::CaptureEvent,
        ) -> quasar_client_core::input_capture::CaptureOutcome {
            self.policy.borrow_mut().handle(event, true)
        }

        fn capture_state(&self) -> CaptureState {
            self.policy.borrow().state()
        }

        fn flow(&self) -> quasar_client_core::input_capture::InputFlow {
            quasar_client_core::input_capture::InputFlow {
                open: true,
                session: Some(uuid::Uuid::from_u128(1)),
                releases: 0,
            }
        }

        fn with_held<R>(
            &self,
            read: impl FnOnce(&quasar_client_core::input_capture::HeldInput) -> R,
        ) -> R {
            read(&self.held)
        }
    }

    struct NoLock;

    impl PointerLock for NoLock {
        fn lock(&mut self, _: Option<(f64, f64)>) {}
        fn unlock(&mut self) {}
    }

    /// What reached the host: the gamepad slots each pad id's states were sent under, and the
    /// pointer events.
    #[derive(Default)]
    struct Recording {
        gate: OpenGate,
        held: std::cell::RefCell<quasar_client_core::input_capture::HeldInput>,
        sent: std::cell::RefCell<Vec<quasar_client_core::input::InputEvent>>,
    }

    impl InputTarget for Recording {
        fn send(&self, event: &quasar_client_core::input::InputEvent) -> Result<(), String> {
            if matches!(event, quasar_client_core::input::InputEvent::Gamepad { .. })
                || self.gate.capture_state().forwards_keyboard_and_mouse()
            {
                self.held.borrow_mut().observe(event);
                self.sent.borrow_mut().push(event.clone());
            }
            Ok(())
        }

        fn capture(
            &self,
            event: quasar_client_core::input_capture::CaptureEvent,
        ) -> quasar_client_core::input_capture::CaptureOutcome {
            self.gate.capture(event)
        }

        fn capture_state(&self) -> CaptureState {
            self.gate.capture_state()
        }

        fn flow(&self) -> quasar_client_core::input_capture::InputFlow {
            self.gate.flow()
        }

        fn with_held<R>(
            &self,
            read: impl FnOnce(&quasar_client_core::input_capture::HeldInput) -> R,
        ) -> R {
            read(&self.held.borrow())
        }
    }

    const TOUCH: u64 = 0x7068_6f74_6f6e;
    const PAD: u64 = 0x1000;

    fn router() -> GameInput<Recording> {
        GameInput::attach(Recording::default(), Box::new(NoLock), true, None)
    }

    /// The slot each pad sits in, by core's own bookkeeping.
    fn slots(input: &GameInput<Recording>) -> (Option<u32>, Option<u32>) {
        (
            input.router().gamepad_index(PAD),
            input.router().gamepad_index(TOUCH),
        )
    }

    /// The touch pad shown first, a physical controller connected later: the controller takes
    /// pad 0 (its Start hold summons the HUD) and the touch pad follows it; unplugged again, the
    /// touch pad is pad 0.
    #[test]
    fn a_controller_connected_after_the_touch_pad_takes_pad_0() {
        let mut input = router();
        let t0 = Instant::now();
        let touch = GamepadSnapshot::new(TOUCH);
        input.gamepads_with_touch(t0, &[], Some(touch));
        assert_eq!(slots(&input), (None, Some(0)));
        let pad = GamepadSnapshot::new(PAD);
        input.gamepads_with_touch(t0 + Duration::from_millis(20), &[pad], Some(touch));
        assert_eq!(slots(&input), (Some(0), Some(1)));
        // Steady: nothing moves on later polls.
        input.gamepads_with_touch(t0 + Duration::from_millis(40), &[pad], Some(touch));
        assert_eq!(slots(&input), (Some(0), Some(1)));
        input.gamepads_with_touch(t0 + Duration::from_millis(60), &[], Some(touch));
        assert_eq!(slots(&input), (None, Some(0)));
    }

    /// A controller connected first and the touch pad shown later (the person turned Controls
    /// on): the controller keeps pad 0.
    #[test]
    fn the_touch_pad_shown_after_a_controller_comes_after_it() {
        let mut input = router();
        let t0 = Instant::now();
        let pad = GamepadSnapshot::new(PAD);
        input.gamepads_with_touch(t0, &[pad], None);
        assert_eq!(slots(&input), (Some(0), None));
        input.gamepads_with_touch(
            t0 + Duration::from_millis(20),
            &[pad],
            Some(GamepadSnapshot::new(TOUCH)),
        );
        assert_eq!(slots(&input), (Some(0), Some(1)));
        // Taken away: the controller stays where it is.
        input.gamepads_with_touch(t0 + Duration::from_millis(40), &[pad], None);
        assert_eq!(slots(&input), (Some(0), None));
    }

    /// Released (the HUD was summoned), a tap captures again without clicking in the game, and
    /// the next tap clicks; a released finger's motion captures and moves the game's pointer.
    #[test]
    fn a_released_tap_engages_without_clicking() {
        use quasar_client_core::input::{InputEvent, InputPlatform};
        let button = |pressed| RawInput::Button {
            platform: InputPlatform::Macos,
            button: 0,
            pressed,
        };
        let clicks = |input: &GameInput<Recording>| {
            input
                .router()
                .target()
                .sent
                .borrow()
                .iter()
                .filter(|event| matches!(event, InputEvent::MouseButton { .. }))
                .count()
        };
        let mut input = router();
        assert_eq!(input.capture_state(), CaptureState::PointerLocked);
        input.summon_hud();
        assert_eq!(input.capture_state(), CaptureState::Released);
        input.touch_pointer(&[button(true), button(false)]);
        assert_eq!(input.capture_state(), CaptureState::PointerLocked);
        assert_eq!(clicks(&input), 0, "the engaging tap is not the game's");
        input.touch_pointer(&[button(true), button(false)]);
        assert_eq!(clicks(&input), 2);
        input.summon_hud();
        input.touch_pointer(&[RawInput::PointerDelta { dx: 3.0, dy: 0.0 }]);
        assert_eq!(input.capture_state(), CaptureState::PointerLocked);
        assert!(input
            .router()
            .target()
            .sent
            .borrow()
            .iter()
            .any(|event| matches!(event, InputEvent::MouseMoveRelative { .. })));
    }

    #[test]
    fn input_built_after_the_gate_opened_reads_it_at_once() {
        // Built on a later layout, after core's state that opened the gate was published: the
        // session's automatic capture and the pad poll must not wait for the next one.
        let input = GameInput::attach(OpenGate::default(), Box::new(NoLock), true, None);
        assert_eq!(input.capture_state(), CaptureState::PointerLocked);
        assert!(input.poll_interval().is_some(), "the pad poll is wanted");
    }

    #[test]
    fn pointer_lock_lost_routes_through_the_capture_policy() {
        use quasar_client_core::input_capture::{CaptureEvent, CaptureOutcome};
        use std::cell::Cell;

        #[derive(Default)]
        struct CaptureLog {
            gate: OpenGate,
            events: RefCell<Vec<CaptureEvent>>,
        }

        impl InputTarget for CaptureLog {
            fn send(&self, event: &quasar_client_core::input::InputEvent) -> Result<(), String> {
                self.gate.send(event)
            }

            fn capture(&self, event: CaptureEvent) -> CaptureOutcome {
                self.events.borrow_mut().push(event);
                self.gate.capture(event)
            }

            fn capture_state(&self) -> CaptureState {
                self.gate.capture_state()
            }

            fn flow(&self) -> quasar_client_core::input_capture::InputFlow {
                self.gate.flow()
            }

            fn with_held<R>(
                &self,
                read: impl FnOnce(&quasar_client_core::input_capture::HeldInput) -> R,
            ) -> R {
                self.gate.with_held(read)
            }
        }

        #[derive(Default, Clone)]
        struct CountingLock {
            unlocks: Rc<Cell<u32>>,
        }

        impl PointerLock for CountingLock {
            fn lock(&mut self, _: Option<(f64, f64)>) {}
            fn unlock(&mut self) {
                self.unlocks.set(self.unlocks.get() + 1);
            }
        }

        // Pointer-locked: losing the lock emits PointerLockLost, releases, unlocks and notifies.
        let lock = CountingLock::default();
        let changes = Rc::new(Cell::new(0u32));
        let on_change = {
            let changes = Rc::clone(&changes);
            Rc::new(move || changes.set(changes.get() + 1))
        };
        let mut input = GameInput::attach(
            CaptureLog::default(),
            Box::new(lock.clone()),
            true,
            Some(on_change),
        );
        assert_eq!(input.capture_state(), CaptureState::PointerLocked);
        let changes_before = changes.get();
        input.pointer_lock_lost();
        assert_eq!(input.capture_state(), CaptureState::Released);
        assert_eq!(lock.unlocks.get(), 1);
        assert_eq!(changes.get(), changes_before + 1);
        assert_eq!(
            input.router().target().events.borrow().last(),
            Some(&CaptureEvent::PointerLockLost)
        );

        // Already released: losing the lock is a no-op.
        input.pointer_lock_lost();
        assert_eq!(input.capture_state(), CaptureState::Released);
        assert_eq!(lock.unlocks.get(), 1);
        assert_eq!(changes.get(), changes_before + 1);

        // Captured without a pointer lock: losing a lock never held changes nothing.
        let lock = CountingLock::default();
        let changes = Rc::new(Cell::new(0u32));
        let on_change = {
            let changes = Rc::clone(&changes);
            Rc::new(move || changes.set(changes.get() + 1))
        };
        let mut input = GameInput::attach_with(
            CaptureLog::default(),
            Box::new(lock.clone()),
            EngageMode::NO_POINTER_LOCK,
            true,
            Some(on_change),
        );
        assert_eq!(input.capture_state(), CaptureState::Captured);
        let changes_before = changes.get();
        input.pointer_lock_lost();
        assert_eq!(input.capture_state(), CaptureState::Captured);
        assert_eq!(lock.unlocks.get(), 0);
        assert_eq!(changes.get(), changes_before);
        assert_eq!(
            input.router().target().events.borrow().last(),
            Some(&CaptureEvent::PointerLockLost)
        );
    }
}
