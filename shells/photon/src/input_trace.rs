//! A trace of game input for live checks, **debug builds only**: with `PHOTON_INPUT_TRACE=1` it
//! prints, on stderr, every raw event the monitor routes, every wire event the router hands core,
//! every capture event with the release burst it triggers, and every change of the video
//! geometry. Off unless the variable is set; nothing here changes what is sent. Raw events are
//! traced only while core's input gate is open (a session is playing): outside one, keys are
//! someone typing into a form, a password included.
//!
//! In a release build (`debug_assertions` off) the trace does not exist: [`enabled`] is a constant
//! `false`, [`line`] is empty, [`Traced`] forwards straight to its target, and the variable's name
//! is not in the binary. A keystroke log must not be one environment variable away in a shipped
//! app. Same rule as the `PHOTON_DEV_*` sign-in (`dev_login.rs`).
//!
//! A line per event, `photon-input: <ms since first trace> <kind> ...`. A send line records core's
//! gate as this module reads it just before the send (`gate=open` when core will put the event on
//! the wire: playback, and capture for keyboard and mouse or a release of a press the host holds),
//! so a reader can tell "sent" from "handed to core and dropped by its gate".

#[cfg(debug_assertions)]
use quasar_client_core::timing::Instant;
#[cfg(debug_assertions)]
use std::sync::OnceLock;

use quasar_client_core::input::InputEvent;
use quasar_client_core::input_capture::{
    CaptureEvent, CaptureOutcome, CaptureState, HeldInput, InputFlow, InputTarget,
};

/// Whether `PHOTON_INPUT_TRACE` is set (to anything but empty or `0`). Read once.
#[cfg(debug_assertions)]
pub fn enabled() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| {
        std::env::var("PHOTON_INPUT_TRACE").is_ok_and(|value| !value.is_empty() && value != "0")
    })
}

/// Release builds never trace.
#[cfg(not(debug_assertions))]
#[inline(always)]
pub const fn enabled() -> bool {
    false
}

/// Print one trace line, if tracing is on.
#[cfg(debug_assertions)]
pub fn line(args: std::fmt::Arguments<'_>) {
    if !enabled() {
        return;
    }
    static START: OnceLock<Instant> = OnceLock::new();
    let ms = START.get_or_init(Instant::now).elapsed().as_millis();
    crate::log_line!("photon-input: {ms} {args}");
}

/// Release builds print nothing.
#[cfg(not(debug_assertions))]
#[inline(always)]
pub fn line(_: std::fmt::Arguments<'_>) {}

/// An [`InputTarget`] that traces what passes through it to `inner` (debug builds; in a release
/// build it only forwards).
pub struct Traced<T> {
    inner: T,
}

impl<T> Traced<T> {
    pub fn new(inner: T) -> Self {
        Traced { inner }
    }
}

/// Whether core's gate lets `event` out now: the rule of `InputSink::send`, read from outside.
#[cfg(debug_assertions)]
fn gate_open<T: InputTarget>(target: &T, event: &InputEvent) -> bool {
    if !target.flow().open {
        return false;
    }
    matches!(event, InputEvent::Gamepad { .. })
        || target.capture_state().forwards_keyboard_and_mouse()
        || target.with_held(|held| held.releases_a_held_press(event))
}

#[cfg(debug_assertions)]
fn wire(event: &InputEvent) -> String {
    event
        .to_wire_json()
        .unwrap_or_else(|error| format!("<unserialisable: {error}>"))
}

#[cfg(debug_assertions)]
impl<T: InputTarget> Traced<T> {
    fn send_traced(&self, event: &InputEvent) -> Result<(), String> {
        let open = gate_open(&self.inner, event);
        let result = self.inner.send(event);
        line(format_args!(
            "send {} gate={} result={}",
            wire(event),
            if open { "open" } else { "closed" },
            match &result {
                Ok(()) => "ok".to_owned(),
                Err(error) => format!("error: {error}"),
            }
        ));
        result
    }

    fn capture_traced(&self, event: CaptureEvent) -> CaptureOutcome {
        let burst: Vec<String> = self
            .inner
            .with_held(|held| held.release_burst())
            .iter()
            .map(wire)
            .collect();
        let releases_before = self.inner.flow().releases;
        let outcome = self.inner.capture(event);
        let flow = self.inner.flow();
        let held_after = self.inner.with_held(|held| held.held_count());
        let released = flow.releases != releases_before;
        line(format_args!(
            "capture {event:?} -> {outcome:?}; release burst {}; held after {held_after}",
            if released {
                format!("sent [{}]", burst.join(", "))
            } else {
                format!("not run (held before: {})", burst.len())
            }
        ));
        outcome
    }
}

impl<T: InputTarget> InputTarget for Traced<T> {
    fn send(&self, event: &InputEvent) -> Result<(), String> {
        #[cfg(debug_assertions)]
        if enabled() {
            return self.send_traced(event);
        }
        self.inner.send(event)
    }

    fn capture(&self, event: CaptureEvent) -> CaptureOutcome {
        #[cfg(debug_assertions)]
        if enabled() {
            return self.capture_traced(event);
        }
        self.inner.capture(event)
    }

    fn capture_state(&self) -> CaptureState {
        self.inner.capture_state()
    }

    fn flow(&self) -> InputFlow {
        self.inner.flow()
    }

    fn with_held<R>(&self, read: impl FnOnce(&HeldInput) -> R) -> R {
        self.inner.with_held(read)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    /// Records what reaches it, with core's gate open for one session.
    #[derive(Default)]
    struct Recorder {
        sent: RefCell<Vec<InputEvent>>,
        captures: RefCell<Vec<CaptureEvent>>,
        held: HeldInput,
    }

    impl InputTarget for Recorder {
        fn send(&self, event: &InputEvent) -> Result<(), String> {
            self.sent.borrow_mut().push(event.clone());
            Ok(())
        }

        fn capture(&self, event: CaptureEvent) -> CaptureOutcome {
            self.captures.borrow_mut().push(event);
            quasar_client_core::input_capture::CapturePolicy::new().handle(event, true)
        }

        fn capture_state(&self) -> CaptureState {
            CaptureState::PointerLocked
        }

        fn flow(&self) -> InputFlow {
            InputFlow {
                open: true,
                session: Some(uuid::Uuid::from_u128(1)),
                releases: 0,
            }
        }

        fn with_held<R>(&self, read: impl FnOnce(&HeldInput) -> R) -> R {
            read(&self.held)
        }
    }

    #[test]
    fn traced_target_passes_every_send_and_capture_through_unchanged() {
        let traced = Traced::new(Recorder::default());
        let event = InputEvent::MouseMoveRelative {
            dx: 2.0,
            dy: -4.0,
            seq: None,
            tc: None,
        };
        assert_eq!(traced.send(&event), Ok(()));
        let outcome = traced.capture(CaptureEvent::DeliberateRelease);
        assert_eq!(
            outcome,
            quasar_client_core::input_capture::CapturePolicy::new()
                .handle(CaptureEvent::DeliberateRelease, true)
        );
        assert_eq!(*traced.inner.sent.borrow(), vec![event]);
        assert_eq!(
            *traced.inner.captures.borrow(),
            vec![CaptureEvent::DeliberateRelease]
        );
        assert_eq!(traced.capture_state(), CaptureState::PointerLocked);
    }
}
