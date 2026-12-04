//! The display stays awake while a stream plays (U11; design language §4, macOS row: "wake
//! assertion in-stream"), as the web client holds a screen wake lock during play
//! (`lib/screenWakeLock.ts`).
//!
//! [`KeepAwake`] holds at most one assertion and follows one fact, "a stream is playing on
//! screen" (`AppModel::stream_playing`): taken when play starts, released when the session ends,
//! detaches or fails, when the app quits ([`KeepAwake::release`]), and on drop, so an unwinding
//! view gives it back too. A process that dies holds nothing either: macOS drops a process's
//! power assertions with it.
//!
//! The system call is behind [`AssertionApi`]: the platform layer's `WakeAssertion` (on macOS
//! `platform::macos::awake::IoPm`, `IOPMAssertionCreateWithName`, "prevent user idle display
//! sleep"; on iOS and tvOS `UIApplication.isIdleTimerDisabled` through the host, one flag for the
//! app whose holds [`SharedSwitch`] counts; on Linux `org.freedesktop.ScreenSaver.Inhibit` or the
//! portal's, `platform::linux::wake`); the tests drive the lifecycle through a fake.

/// Takes and gives back one power assertion.
pub trait AssertionApi {
    /// Keep the display awake; the assertion's id.
    fn take(&mut self, reason: &str) -> Result<u32, String>;
    /// Give back the assertion `take` returned.
    fn release(&mut self, id: u32);
}

/// Why the display is kept awake (Activity Monitor and `pmset -g assertions` show it).
pub const REASON: &str = "Photon: a stream is playing";

/// At most one assertion, held while a stream plays.
pub struct KeepAwake<A: AssertionApi> {
    api: A,
    held: Option<u32>,
    /// Play started and the assertion was refused: said once, not tried again until play stops.
    refused: bool,
}

impl<A: AssertionApi> KeepAwake<A> {
    pub fn new(api: A) -> Self {
        KeepAwake {
            api,
            held: None,
            refused: false,
        }
    }

    /// Follow whether a stream is playing now: take the assertion when it starts, give it back
    /// when it stops. Cheap when nothing changed (called every frame). Returns whether the
    /// assertion was taken or released by this call.
    pub fn follow(&mut self, playing: bool) -> bool {
        match (playing, self.held) {
            (true, None) if !self.refused => match self.api.take(REASON) {
                Ok(id) => {
                    self.held = Some(id);
                    crate::log_line!("photon: display kept awake while the stream plays");
                    true
                }
                Err(error) => {
                    self.refused = true;
                    crate::log_line!("photon: display sleep not held off: {error}");
                    false
                }
            },
            (false, _) => {
                self.refused = false;
                self.release()
            }
            _ => false,
        }
    }

    /// Give the assertion back now (the session ended, the app is quitting). Returns whether one
    /// was held.
    pub fn release(&mut self) -> bool {
        let Some(id) = self.held.take() else {
            return false;
        };
        self.api.release(id);
        crate::log_line!("photon: display may sleep again");
        true
    }

    /// An assertion is held now.
    pub fn held(&self) -> bool {
        self.held.is_some()
    }
}

impl<A: AssertionApi> Drop for KeepAwake<A> {
    fn drop(&mut self) {
        self.release();
    }
}

/// One system switch that several assertions share (iOS and tvOS: the idle timer,
/// `UIApplication.isIdleTimerDisabled`, a single flag for the whole app): on while any id
/// [`SharedSwitch::take`] handed out is still held, off when the last is given back. An id is
/// given back once; a second release, or an id never handed out, changes nothing.
#[derive(Debug, Default)]
pub struct SharedSwitch {
    held: std::collections::BTreeSet<u32>,
    next: u32,
}

impl SharedSwitch {
    /// A new hold: its id, and whether the switch must be turned on now (the first hold).
    pub fn take(&mut self) -> (u32, bool) {
        self.next = self.next.wrapping_add(1);
        while self.held.contains(&self.next) || self.next == 0 {
            self.next = self.next.wrapping_add(1);
        }
        let first = self.held.is_empty();
        self.held.insert(self.next);
        (self.next, first)
    }

    /// Give `id` back. Whether the switch must be turned off now (the last hold went).
    pub fn release(&mut self, id: u32) -> bool {
        self.held.remove(&id) && self.held.is_empty()
    }

    /// Whether any hold is out.
    pub fn on(&self) -> bool {
        !self.held.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_shared_switch_is_on_while_any_hold_is_out() {
        let mut switch = SharedSwitch::default();
        assert!(!switch.on());
        let (first, turn_on) = switch.take();
        assert!(turn_on, "the first hold turns it on");
        let (second, turn_on) = switch.take();
        assert!(!turn_on, "already on");
        assert_ne!(first, second);
        assert!(!switch.release(first), "another hold is out");
        assert!(switch.on());
        assert!(
            !switch.release(first),
            "a second release of the same id changes nothing"
        );
        assert!(
            !switch.release(999),
            "an id never handed out changes nothing"
        );
        assert!(switch.release(second), "the last hold turns it off");
        assert!(!switch.on());
        let (_, turn_on) = switch.take();
        assert!(turn_on, "on again from off");
    }
    use std::cell::RefCell;
    use std::rc::Rc;

    /// Records every call; refuses while `refuse` is set.
    #[derive(Clone, Default)]
    struct Fake {
        calls: Rc<RefCell<Vec<String>>>,
        refuse: Rc<RefCell<bool>>,
        next: Rc<RefCell<u32>>,
    }

    impl AssertionApi for Fake {
        fn take(&mut self, reason: &str) -> Result<u32, String> {
            if *self.refuse.borrow() {
                self.calls.borrow_mut().push("refused".into());
                return Err("no".into());
            }
            let id = {
                let mut next = self.next.borrow_mut();
                *next += 1;
                *next
            };
            self.calls.borrow_mut().push(format!("take {id} {reason}"));
            Ok(id)
        }

        fn release(&mut self, id: u32) {
            self.calls.borrow_mut().push(format!("release {id}"));
        }
    }

    fn calls(fake: &Fake) -> Vec<String> {
        fake.calls.borrow().clone()
    }

    #[test]
    fn held_while_playing_and_released_when_play_stops() {
        let fake = Fake::default();
        let mut awake = KeepAwake::new(fake.clone());
        assert!(!awake.follow(false), "nothing to release before play");
        assert!(awake.follow(true));
        // Every frame asks again: one assertion only.
        assert!(!awake.follow(true));
        assert!(awake.held());
        // The session ended, detached or failed: playing goes false.
        assert!(awake.follow(false));
        assert!(!awake.held());
        // The next session takes a fresh one.
        assert!(awake.follow(true));
        assert_eq!(
            calls(&fake),
            [
                format!("take 1 {REASON}"),
                "release 1".to_owned(),
                format!("take 2 {REASON}"),
            ]
        );
    }

    #[test]
    fn quitting_releases_and_dropping_releases() {
        let fake = Fake::default();
        let mut awake = KeepAwake::new(fake.clone());
        awake.follow(true);
        // The app's quit path.
        assert!(awake.release());
        assert!(!awake.release(), "released once");
        awake.follow(true);
        // A view torn down (or unwinding) mid-stream.
        drop(awake);
        assert_eq!(calls(&fake).last().map(String::as_str), Some("release 2"));
        assert_eq!(
            calls(&fake)
                .iter()
                .filter(|c| c.starts_with("release"))
                .count(),
            2
        );
    }

    #[test]
    fn a_refusal_is_not_retried_every_frame() {
        let fake = Fake::default();
        *fake.refuse.borrow_mut() = true;
        let mut awake = KeepAwake::new(fake.clone());
        assert!(!awake.follow(true));
        assert!(!awake.follow(true));
        assert_eq!(calls(&fake), ["refused"]);
        // Play stops and starts again: tried once more.
        *fake.refuse.borrow_mut() = false;
        awake.follow(false);
        assert!(awake.follow(true));
        assert!(awake.held());
        drop(awake);
        assert_eq!(calls(&fake).last().map(String::as_str), Some("release 1"));
    }
}
