//! What the shell does when the server ends the session it is showing (ACC-129 / ACC-132).
//!
//! Kept free of GTK types so the decision stays a pure function. The module lives in the
//! `photon-linux` bin crate, so its tests only run where GTK4 and libadwaita are installed. It
//! mirrors `SessionEndPresentation.returnsToLibrary` in the
//! Apple shells.

use quasar_client_core::player::SessionEndReason;

/// Whether this snapshot is the one where the server's end reason first appears, which is when
/// the shell leaves the session screen for the library. Both reasons do: `GameExited` silently
/// (the core raises no problem for it), `EntitlementRevoked` with the core's
/// `ProblemKind::SessionEnded` notice in the library's info-toned banner.
///
/// Edge-triggered rather than "the reason is set": the core keeps the reason until the next
/// launch clears it, and a level check would send a later launch back to the library.
pub fn returns_to_library(old: Option<SessionEndReason>, new: Option<SessionEndReason>) -> bool {
    old.is_none() && new.is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn leaves_on_the_edge_for_both_reasons() {
        assert!(returns_to_library(None, Some(SessionEndReason::GameExited)));
        assert!(returns_to_library(
            None,
            Some(SessionEndReason::EntitlementRevoked)
        ));
    }

    #[test]
    fn does_not_leave_while_the_reason_stays_set() {
        let reason = Some(SessionEndReason::GameExited);
        assert!(!returns_to_library(reason, reason));
    }

    #[test]
    fn does_not_leave_without_a_reason_or_when_it_clears() {
        assert!(!returns_to_library(None, None));
        assert!(!returns_to_library(
            Some(SessionEndReason::EntitlementRevoked),
            None
        ));
    }
}
