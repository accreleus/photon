//! Which runtime an event belongs to.
//!
//! A storage job runs on a runtime's worker and reports back over a channel. A runtime that has
//! been replaced (Change server, opening another server) keeps running its queued job, and its
//! result can arrive after the next runtime is live. Acting on it then files one server's outcome
//! under another (a late "signed in" making the old server current while the new server's player
//! is the one on screen). So every runtime event carries the epoch of the runtime that queued it,
//! and the view acts on it only while that runtime is still the live one. Events that do not come
//! from a runtime (removing a server, forgetting a sign-in locally) are not tied to one.

/// The live runtime's epoch. Advanced whenever a runtime is installed or retired, and whenever a
/// pending open is superseded.
#[derive(Debug, Default)]
pub struct Epoch {
    current: u64,
}

/// An event and where it came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Tagged<E> {
    /// From the runtime (or pending open) of this epoch.
    Runtime { epoch: u64, event: E },
    /// From no runtime: always delivered.
    Local(E),
}

impl Epoch {
    pub fn current(&self) -> u64 {
        self.current
    }

    /// Everything tagged before this call is stale from now on. Returns the new epoch.
    pub fn advance(&mut self) -> u64 {
        self.current += 1;
        self.current
    }

    /// Tag an event from the live runtime.
    pub fn tag<E>(&self, event: E) -> Tagged<E> {
        Tagged::Runtime {
            epoch: self.current,
            event,
        }
    }

    /// The event, if it is local or from the live runtime; `None` (dropped) otherwise.
    pub fn admit<E>(&self, tagged: Tagged<E>) -> Option<E> {
        match tagged {
            Tagged::Runtime { epoch, event } if epoch == self.current => Some(event),
            Tagged::Runtime { .. } => None,
            Tagged::Local(event) => Some(event),
        }
    }
}

/// Something said about the live runtime's sign-in (the "not remembered" alert). It holds only
/// while that runtime is the live one: a new server, a re-opened server or Change server voids it
/// without anyone having to remember to clear it.
#[derive(Debug, Default)]
pub struct Note {
    raised_at: Option<u64>,
}

impl Note {
    /// Say it about the live runtime's sign-in.
    pub fn raise(&mut self, epoch: &Epoch) {
        self.raised_at = Some(epoch.current);
    }

    /// The person closed it, or a later sign-in outcome of the same runtime replaced it.
    pub fn clear(&mut self) {
        self.raised_at = None;
    }

    /// Whether to show it now.
    pub fn showing(&self, epoch: &Epoch) -> bool {
        self.raised_at == Some(epoch.current)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The alert raised for one runtime's sign-in is not shown for the next runtime's, nor
    /// after that runtime reports another outcome.
    #[test]
    fn a_note_holds_only_for_the_runtime_it_was_raised_for() {
        let mut epoch = Epoch::default();
        let mut note = Note::default();
        epoch.advance(); // server A
        note.raise(&epoch);
        assert!(note.showing(&epoch));
        epoch.advance(); // Change server
        epoch.advance(); // server B, whose sign-in is kept
        assert!(!note.showing(&epoch), "A's alert shown for B");

        note.raise(&epoch);
        note.clear(); // B signed in again, and this time it was kept
        assert!(!note.showing(&epoch));
    }

    /// The review's sequence: sign in to slow server A, Change server, open server B and sign
    /// in, then A's job finishes. A's result must not be acted on; B's must.
    #[test]
    fn a_late_event_from_a_replaced_runtime_is_dropped() {
        let mut epoch = Epoch::default();
        let a = epoch.advance(); // A installed
        let a_signed_in = epoch.tag("A signed in");
        epoch.advance(); // Change server retires A
        let b = epoch.advance(); // B installed
        assert_ne!(a, b);
        let b_signed_in = epoch.tag("B signed in");

        assert_eq!(epoch.admit(a_signed_in), None, "A's late result is stale");
        assert_eq!(epoch.admit(b_signed_in), Some("B signed in"));
        assert_eq!(epoch.admit(Tagged::Local("removed")), Some("removed"));
    }

    #[test]
    fn retiring_without_a_replacement_also_makes_events_stale() {
        let mut epoch = Epoch::default();
        epoch.advance();
        let restored = epoch.tag("restored");
        epoch.advance(); // Change server, back to the list
        assert_eq!(epoch.admit(restored), None);
    }
}
