//! The record a page leaves for the page loaded next in its tab, and who may use it.
//!
//! A page that plays a session writes the record as it goes away (`page.rs`,
//! `sessionStorage`: this tab only); the page loaded next in the tab rejoins that session, as
//! after a reload. The record is used only inside the server's short grace, and only by a page
//! signed in to the same account as the page that played: it carries that account's id, never
//! the token.
//!
//! Plain `std`, so its tests run on the host (`scripts/check/check-photon-web.sh`).

/// How long after a page left its session is still rejoined: the server's peer-rejoin grace (one
/// second, then ten) with room for the page to load. Later (a tab reopened, a return from
/// another site), the session is gone, and Home offers whatever the server still lists.
pub(crate) const REJOIN_WITHIN_MS: i64 = 15_000;

/// Whether a page loaded at `now` (UNIX ms), signed in to the account `here`, rejoins the
/// session that a page left at `left_at`, signed in to the account `left_by` (account ids):
/// inside the grace, and the same account. A record that does not say whose it is, and a page
/// that does not know its account, rejoin nothing.
pub(crate) fn rejoins(left_at: i64, left_by: Option<&str>, now: i64, here: Option<&str>) -> bool {
    let in_time = now
        .checked_sub(left_at)
        .is_some_and(|age| (0..=REJOIN_WITHIN_MS).contains(&age));
    in_time && left_by.is_some() && left_by == here
}

/// Whether a page that is shown voids the record it left as it went away. A page that went
/// away and is shown again (`shown_again`: the browser kept it) loads itself anew, and that
/// load is the one the record is for: it stays. A page shown for the first time has no page
/// before it whose record it could be.
pub(crate) fn voids_its_record(shown_again: bool) -> bool {
    !shown_again
}

/// Whether a page that goes away writes its record. A page that was kept, shown again and now
/// goes away to load itself anew (`restored`) has written it already, when the person left: the
/// grace counts from then, so that record stays as it is.
pub(crate) fn writes_its_record(restored: bool) -> bool {
    !restored
}

#[cfg(test)]
mod tests {
    use super::{REJOIN_WITHIN_MS, rejoins, voids_its_record, writes_its_record};

    const LEFT: i64 = 1_800_000_000_000;

    #[test]
    fn a_record_is_rejoined_inside_the_grace_by_the_same_account_only() {
        let (u1, u2) = (Some("made-up-account-1"), Some("made-up-account-2"));
        // (when the next page loads, who left, who is here, rejoined)
        let table = [
            (LEFT, u1, u1, true),
            (LEFT + 2_000, u1, u1, true),
            (LEFT + REJOIN_WITHIN_MS, u1, u1, true),
            (LEFT + REJOIN_WITHIN_MS + 1, u1, u1, false),
            (LEFT - 1, u1, u1, false),
            // Another account signed in, or none, in the meantime.
            (LEFT + 2_000, u1, u2, false),
            (LEFT + 2_000, u1, None, false),
            // A record that does not say whose it is.
            (LEFT + 2_000, None, u1, false),
            (LEFT + 2_000, None, None, false),
        ];
        for (now, left_by, here, rejoined) in table {
            assert_eq!(
                rejoins(LEFT, left_by, now, here),
                rejoined,
                "{} ms after, left by {left_by:?}, here {here:?}",
                now - LEFT
            );
        }
        assert!(!rejoins(i64::MIN, u1, i64::MAX, u1), "no overflow");
    }

    #[test]
    fn only_a_page_that_was_kept_and_is_shown_again_keeps_its_record() {
        assert!(voids_its_record(false), "a first load, or a reload");
        assert!(!voids_its_record(true), "restored by Back or Forward");
    }

    #[test]
    fn the_grace_counts_from_when_the_person_left_not_from_the_reload_after_a_return() {
        // Left at LEFT (the record is written), kept by the browser, shown again ten minutes
        // later, and going away once more to load itself anew.
        assert!(writes_its_record(false), "the page is left");
        let back_after = 600_000;
        assert!(!voids_its_record(true) && !writes_its_record(true));
        // So the record still says LEFT, and the page loaded next finds it too old.
        assert!(!rejoins(LEFT, Some("a"), LEFT + back_after, Some("a")));
        // Shown again within the grace, the same record is still good.
        assert!(rejoins(LEFT, Some("a"), LEFT + 4_000, Some("a")));
    }
}
