//! The reap rule for a retired runtime and its layer, and the retire order for its game input
//! (`retiring.rs`, `game_input::InputSlot`), on stand-ins: no GPUI window, no AppKit. The real
//! types are a `PlayerRuntime`, a `CAMetalLayer`, core's `InputSink` and the `CursorLock`.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use photon::game_input::{GameInput, InputSlot, PointerLock};
use photon::retiring::{reap, retire_with, Finishes, Retiring};
use quasar_client_core::input::{InputEvent, InputPlatform, RawInput};
use quasar_client_core::input_capture::{
    CaptureEvent, CaptureOutcome, CapturePolicy, CaptureState, Disposition, HeldInput, InputFlow,
    InputTarget,
};

type Log = Rc<RefCell<Vec<&'static str>>>;

struct FakeRuntime {
    finished: Cell<bool>,
    log: Log,
}

impl Finishes for FakeRuntime {
    fn is_finished(&self) -> bool {
        self.finished.get()
    }
}

impl Drop for FakeRuntime {
    fn drop(&mut self) {
        self.log.borrow_mut().push("runtime");
    }
}

struct FakeLayer(Log);

impl Drop for FakeLayer {
    fn drop(&mut self) {
        self.0.borrow_mut().push("layer");
    }
}

fn parked(log: &Log, finished: bool) -> (Rc<FakeRuntime>, Vec<Retiring<FakeRuntime, FakeLayer>>) {
    let runtime = Rc::new(FakeRuntime {
        finished: Cell::new(finished),
        log: Rc::clone(log),
    });
    let list = vec![Retiring::new(
        Rc::clone(&runtime),
        FakeLayer(Rc::clone(log)),
    )];
    (runtime, list)
}

#[test]
fn a_running_worker_keeps_the_runtime_and_its_layer() {
    let log = Log::default();
    let (runtime, mut list) = parked(&log, false);
    drop(runtime);
    reap(&mut list);
    assert_eq!(list.len(), 1);
    assert!(log.borrow().is_empty());
}

#[test]
fn a_finished_worker_is_not_enough_while_anything_else_holds_the_runtime() {
    let log = Log::default();
    let (callback_copy, mut list) = parked(&log, true);
    reap(&mut list);
    assert_eq!(list.len(), 1, "a captured clone still reaches the engine");
    assert!(log.borrow().is_empty(), "{:?}", log.borrow());

    drop(callback_copy);
    reap(&mut list);
    assert!(list.is_empty());
}

#[test]
fn the_runtime_is_dropped_before_its_layer() {
    let log = Log::default();
    let (runtime, mut list) = parked(&log, true);
    drop(runtime);
    reap(&mut list);
    assert_eq!(*log.borrow(), ["runtime", "layer"]);
}

// --- game input goes before the runtime (`retire_with`) ----------------------------------------

/// One runtime's input path: core's gate open for one playing session, recording what reaches
/// that runtime's host. Shared with the test through an `Rc`, as the engine is with the player.
#[derive(Default)]
struct Host {
    policy: RefCell<CapturePolicy>,
    held: RefCell<HeldInput>,
    sent: RefCell<Vec<InputEvent>>,
}

#[derive(Clone, Default)]
struct Sink(Rc<Host>);

impl InputTarget for Sink {
    fn send(&self, event: &InputEvent) -> Result<(), String> {
        self.0.held.borrow_mut().observe(event);
        self.0.sent.borrow_mut().push(event.clone());
        Ok(())
    }

    fn capture(&self, event: CaptureEvent) -> CaptureOutcome {
        self.0.policy.borrow_mut().handle(event, true)
    }

    fn capture_state(&self) -> CaptureState {
        self.0.policy.borrow().state()
    }

    fn flow(&self) -> InputFlow {
        InputFlow {
            open: true,
            session: Some(uuid::Uuid::from_u128(1)),
            releases: 0,
        }
    }

    fn with_held<R>(&self, read: impl FnOnce(&HeldInput) -> R) -> R {
        read(&self.0.held.borrow())
    }
}

struct Lock(Log);

impl PointerLock for Lock {
    fn lock(&mut self, _: Option<(f64, f64)>) {
        self.0.borrow_mut().push("lock");
    }

    fn unlock(&mut self) {
        self.0.borrow_mut().push("unlock");
    }
}

/// `W` down, as the event monitor hands it over.
fn w_down() -> RawInput {
    RawInput::Key {
        platform: InputPlatform::Macos,
        keycode: 0x0D,
        pressed: true,
        repeat: false,
        flags: 0,
    }
}

/// Game input for `sink`, built as `attach_input` builds it once a window is there: the window is
/// key, so core's automatic capture locks the pointer at once.
fn attach(slot: &InputSlot<Sink>, sink: Sink, log: &Log) {
    slot.await_window(sink);
    let built = slot.try_attach(Some(()), |sink, ()| {
        Some(GameInput::attach(
            sink,
            Box::new(Lock(Rc::clone(log))),
            true,
            None,
        ))
    });
    assert_eq!(built, Ok(true));
}

#[test]
fn game_input_is_detached_and_the_pointer_unlocked_before_the_runtime_is_retired() {
    let log = Log::default();
    let slot = InputSlot::default();
    attach(&slot, Sink::default(), &log);
    assert_eq!(
        slot.with_input(|input| input.capture_state()),
        Some(CaptureState::PointerLocked)
    );
    let live = RefCell::new(Some(Rc::new("runtime")));

    retire_with(
        || slot.detach(),
        &live,
        |_| {
            assert!(!slot.is_attached(), "input is gone before the runtime is");
            log.borrow_mut().push("retire");
        },
    );

    assert_eq!(*log.borrow(), ["lock", "unlock", "retire"]);
    assert!(live.borrow().is_none());
    assert!(!slot.is_attached() && !slot.is_awaiting());
}

#[test]
fn input_goes_even_with_no_runtime_live() {
    // Quit, or a second retire on the same path (`install` after `begin_pending`).
    let log = Log::default();
    let slot = InputSlot::default();
    attach(&slot, Sink::default(), &log);
    let live: RefCell<Option<Rc<&str>>> = RefCell::new(None);

    retire_with(|| slot.detach(), &live, |_| log.borrow_mut().push("retire"));

    assert_eq!(*log.borrow(), ["lock", "unlock"]);
    assert!(!slot.is_attached());
}

#[test]
fn a_retired_runtime_s_input_cannot_reach_the_next_runtime() {
    let log = Log::default();
    let slot = InputSlot::default();
    let (old, new) = (Sink::default(), Sink::default());
    attach(&slot, old.clone(), &log);
    assert_eq!(
        slot.with_input(|input| input.route(w_down())),
        Some(Disposition::Swallow)
    );
    assert_eq!(old.0.sent.borrow().len(), 1);

    let live = RefCell::new(Some(Rc::new("old runtime")));
    retire_with(|| slot.detach(), &live, |_| {});
    // Between runtimes the monitor finds no input (`with_input` is `None`), so the event goes to
    // the UI (`Disposition::PassToUi`) and to no host.
    assert_eq!(slot.with_input(|input| input.route(w_down())), None);

    attach(&slot, new.clone(), &log);
    assert_eq!(
        slot.with_input(|input| input.capture_state()),
        Some(CaptureState::PointerLocked),
        "a fresh router: the new session's own automatic capture"
    );
    slot.with_input(|input| input.route(w_down()));
    assert_eq!(
        old.0.sent.borrow().len(),
        1,
        "nothing more reached the old host"
    );
    assert_eq!(new.0.sent.borrow().len(), 1);
}

#[test]
fn a_sink_still_waiting_for_a_window_is_dropped_with_its_runtime() {
    let log = Log::default();
    let slot = InputSlot::default();
    let old = Sink::default();
    slot.await_window(old.clone());
    assert!(slot.is_awaiting());

    retire_with(
        || slot.detach(),
        &RefCell::new(Some(Rc::new("old runtime"))),
        |_| {},
    );

    // The layout that would have built it finds nothing to build from.
    let built = slot.try_attach(Some(()), |sink, ()| {
        Some(GameInput::attach(
            sink,
            Box::new(Lock(Rc::clone(&log))),
            true,
            None,
        ))
    });
    assert_eq!(built, Ok(false));
    assert_eq!(Rc::strong_count(&old.0), 1, "the old sink is dropped");
    assert!(log.borrow().is_empty());
}

#[test]
fn a_new_sink_replaces_whatever_the_slot_held() {
    let log = Log::default();
    let slot = InputSlot::default();
    let old = Sink::default();
    attach(&slot, old.clone(), &log);
    attach(&slot, Sink::default(), &log);
    assert_eq!(*log.borrow(), ["lock", "unlock", "lock"]);
    slot.with_input(|input| input.route(w_down()));
    assert!(old.0.sent.borrow().is_empty());
}
