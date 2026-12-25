//! Which budget bounds the re-attach a session is retrying, and when it ends (#172, #213).
//!
//! Sans-IO, like [`super::stall_watch`]: `Player` reports what happened (a rung fired, an attach
//! was made, a failure entered the ladder, time passed unobserved) and asks one question,
//! [`RecoveryBudget::applies`]. Nothing here reads a clock or the phase.
//!
//! There are four budgets and exactly one applies at a time:
//!
//! | Budget | Applies while | Ends | At its end |
//! |---|---|---|---|
//! | [`Budget::Rung`] | a stall-ladder rung's own re-attach is pending | [`BUDGET_MS`] after the rung (after the *first* rung, for a rebuild the engine's exhaustion asked for) | the session is parked: no more attempts, no `DELETE` |
//! | [`Budget::InPlace`] | an in-place signaling episode is open and its clock runs | [`BUDGET_MS`] after the episode's outage began | the stream fails |
//! | [`Budget::AfterRung`] | transport failures follow a rung, with no attach holding [`STABLE_MS`] between them | [`BUDGET_MS`] after the first of them | the stream fails |
//! | [`Budget::Attempts`] | none of the above | at `MAX_REATTACH_ATTEMPTS` | the stream fails |
//!
//! Before this type the three clocks were three `Option<u64>` fields of `Player`, and the
//! winner was whichever branch of `schedule_next_attempt` came first. Three review rounds each
//! found a sequence in which one clock went on running under a state another branch owned. The
//! order is here once, and every caller reads it from here.
//!
//! The single recovery deadline that rungs, the engine's exhaustion and host loss would all
//! read against the contract's `E` is not this: it is the amendment 111 client unit (#232).

/// How long a timed budget lasts (`SIGNALING_REATTACH_BUDGET_MS`).
pub(crate) const BUDGET_MS: u64 = 120_000;

/// How long an attach must hold for the failure after it to be a new outage, with a budget of
/// its own (`SIGNALING_STABLE_RESET_MS`).
pub(crate) const STABLE_MS: u64 = 60_000;

/// The budget that applies to the attempt being scheduled.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Budget {
    /// A rung's own re-attach. Past `ends_at_ms` the session is parked.
    Rung { ends_at_ms: u64 },
    /// An in-place signaling episode. Past `ends_at_ms` the stream fails.
    InPlace { ends_at_ms: u64 },
    /// Transport failures after a rung. Past `ends_at_ms` the stream fails.
    AfterRung { ends_at_ms: u64 },
    /// The attempt count.
    Attempts,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct RecoveryBudget {
    /// A rung of the stall ladder has fired and the session has not played since.
    stall_recovery: bool,
    /// When the first rung of this stall recovery fired.
    first_rung_ms: Option<u64>,
    /// A rung's re-attach is pending, and the time its bound is counted from.
    rung_since_ms: Option<u64>,
    /// The pending rung re-attach reached its bound: nothing more is scheduled.
    parked: bool,
    /// A parked session was started again once (a picture that came back, or an engine that
    /// asked for signaling). Once per stall recovery, so a control plane that stays down is
    /// not asked for ever.
    unparked: bool,
    /// When the transport failures after a rung began.
    failure_started_ms: Option<u64>,
    /// When the last attach of this stall recovery was made.
    attached_at_ms: Option<u64>,
    /// When the outage an open in-place episode is timing began. `None` with the episode open:
    /// its budget is put down (the session plays on an unconfirmed socket).
    in_place_started_ms: Option<u64>,
}

impl RecoveryBudget {
    /// **The one question.** Which budget bounds the attempt being scheduled now, and when it
    /// ends. `in_place_open`: an in-place signaling episode is open (`Player` owns that flag).
    pub(crate) fn applies(&self, in_place_open: bool) -> Budget {
        if let Some(since) = self.rung_since_ms {
            return Budget::Rung {
                ends_at_ms: since.saturating_add(BUDGET_MS),
            };
        }
        if let Some(started) = self.in_place_started_ms.filter(|_| in_place_open) {
            return Budget::InPlace {
                ends_at_ms: started.saturating_add(BUDGET_MS),
            };
        }
        if let Some(started) = self.failure_started_ms {
            return Budget::AfterRung {
                ends_at_ms: started.saturating_add(BUDGET_MS),
            };
        }
        Budget::Attempts
    }

    // --- the stall ladder ----------------------------------------------------------

    /// A rung of the stall ladder fired at `now_ms`: a recovery of its own. It starts the
    /// failure budget afresh and is never charged it.
    pub(crate) fn rung_fired(&mut self, now_ms: u64) {
        self.stall_recovery = true;
        self.first_rung_ms.get_or_insert(now_ms);
        self.rung_since_ms = Some(now_ms);
        self.parked = false;
        self.failure_started_ms = None;
    }

    /// The engine's own recovery ran out during a stall recovery, and policy answers with new
    /// peer connections. That re-attach is bounded from the **first** rung, not from now: an
    /// engine that exhausts again and again on a host that shows no frame is re-attached until
    /// [`BUDGET_MS`] after the stall recovery began, and then the session is parked.
    pub(crate) fn engine_exhausted(&mut self, now_ms: u64) {
        self.stall_recovery = true;
        let first = *self.first_rung_ms.get_or_insert(now_ms);
        self.rung_since_ms = Some(first);
        self.failure_started_ms = None;
    }

    /// The pending rung re-attach reached its bound.
    pub(crate) fn park(&mut self) {
        self.parked = true;
    }

    /// Start a parked session's re-attach again at `now_ms`, with a bound of its own. `false`
    /// if it is not parked or was started again once already.
    pub(crate) fn unpark(&mut self, now_ms: u64) -> bool {
        if !self.parked || self.unparked {
            return false;
        }
        self.parked = false;
        self.unparked = true;
        self.rung_since_ms = Some(now_ms);
        true
    }

    /// A stall recovery is under way: a rung has fired and the session has not played since.
    pub(crate) fn in_stall_recovery(&self) -> bool {
        self.stall_recovery
    }

    /// A rung's own re-attach is pending (parked or not).
    pub(crate) fn rung_pending(&self) -> bool {
        self.rung_since_ms.is_some()
    }

    pub(crate) fn parked(&self) -> bool {
        self.parked
    }

    // --- attaches and failures -----------------------------------------------------

    /// An attach was made at `now_ms`. Returns whether it was a rung's own: the mints that
    /// attach was refused are then not attempts of whatever fails next.
    pub(crate) fn attached(&mut self, now_ms: u64) -> bool {
        let was_rung = self.rung_since_ms.take().is_some();
        self.parked = false;
        if self.stall_recovery {
            self.attached_at_ms = Some(now_ms);
        }
        was_rung
    }

    /// A transport failure entered the ladder at `now_ms`, in place (`in_place`) or as a full
    /// drop. Outside a stall recovery, and while a rung's own re-attach is pending, this
    /// changes nothing.
    ///
    /// An attach that held for [`STABLE_MS`] makes this a **new outage**: the failures before
    /// it are over, and the caller starts the attempt count afresh too (returned `true`), or
    /// the back-off left from them delays every later re-attach and "held a minute" drifts.
    /// A full drop then starts the failure budget if it is not running; an in-place failure
    /// has the episode's own.
    pub(crate) fn failed(&mut self, now_ms: u64, in_place: bool) -> bool {
        if !self.stall_recovery || self.rung_pending() {
            return false;
        }
        let new_outage = self
            .attached_at_ms
            .take()
            .is_some_and(|at| now_ms.saturating_sub(at) >= STABLE_MS);
        if new_outage {
            self.failure_started_ms = None;
        }
        if !in_place {
            self.failure_started_ms.get_or_insert(now_ms);
        }
        new_outage
    }

    /// Time policy did not observe (`gap_ms` between two heartbeats, longer than
    /// `STALL_CLOCK_MAX_GAP_MS`: the machine slept, the process was suspended) is not charged
    /// to the budgets of a stall recovery, as `StallWatch` does not charge it to its clocks.
    pub(crate) fn unobserved(&mut self, gap_ms: u64) {
        for clock in [
            &mut self.rung_since_ms,
            &mut self.failure_started_ms,
            &mut self.first_rung_ms,
        ] {
            if let Some(at) = clock.as_mut() {
                *at = at.saturating_add(gap_ms);
            }
        }
    }

    /// The stall recovery is over: the session plays, or its engine is gone. The in-place
    /// episode's clock is not part of it.
    pub(crate) fn stall_recovery_over(&mut self) {
        *self = Self {
            in_place_started_ms: self.in_place_started_ms,
            ..Self::default()
        };
    }

    // --- the in-place episode ------------------------------------------------------

    /// The outage an in-place episode times began at `now_ms`.
    pub(crate) fn in_place_started(&mut self, now_ms: u64) {
        self.in_place_started_ms = Some(now_ms);
    }

    /// The in-place episode's clock is running.
    pub(crate) fn in_place_running(&self) -> bool {
        self.in_place_started_ms.is_some()
    }

    /// The episode closed, or its outage is over for the player while its socket is still
    /// unconfirmed: the budget is put down.
    pub(crate) fn in_place_over(&mut self) {
        self.in_place_started_ms = None;
    }

    // --- invariants ----------------------------------------------------------------

    /// What must hold of this state whatever happened (`Player::check_invariants`).
    pub(crate) fn violations(&self) -> Vec<String> {
        let mut out = Vec::new();
        if self.parked && self.rung_since_ms.is_none() {
            out.push("parked without a rung re-attach pending".into());
        }
        if self.rung_since_ms.is_some() && !self.stall_recovery {
            out.push("a rung re-attach pending outside a stall recovery".into());
        }
        if self.rung_since_ms.is_some() && self.failure_started_ms.is_some() {
            out.push("a rung re-attach pending with the failure budget running".into());
        }
        if !self.stall_recovery
            && (self.failure_started_ms.is_some()
                || self.attached_at_ms.is_some()
                || self.first_rung_ms.is_some()
                || self.unparked)
        {
            out.push("stall recovery state left behind after it ended".into());
        }
        if self.stall_recovery && self.first_rung_ms.is_none() {
            out.push("a stall recovery with no first rung".into());
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Exactly one budget applies, in a fixed order: a pending rung, then an open in-place
    /// episode whose clock runs, then failures after a rung, then the attempt count.
    #[test]
    fn one_budget_applies_in_a_fixed_order() {
        let mut budget = RecoveryBudget::default();
        assert_eq!(budget.applies(false), Budget::Attempts);
        assert_eq!(
            budget.applies(true),
            Budget::Attempts,
            "an episode with no clock"
        );

        budget.in_place_started(1_000);
        assert_eq!(
            budget.applies(true),
            Budget::InPlace {
                ends_at_ms: 121_000
            }
        );
        assert_eq!(
            budget.applies(false),
            Budget::Attempts,
            "the episode closed"
        );

        budget.rung_fired(5_000);
        assert_eq!(
            budget.applies(true),
            Budget::Rung {
                ends_at_ms: 125_000
            },
            "a pending rung comes first"
        );
        assert!(!budget.attached(6_000) || budget.applies(true) != Budget::Attempts);
        assert_eq!(
            budget.applies(true),
            Budget::InPlace {
                ends_at_ms: 121_000
            }
        );
        budget.in_place_over();
        assert_eq!(
            budget.applies(true),
            Budget::Attempts,
            "the budget put down"
        );

        assert!(!budget.failed(7_000, false));
        assert_eq!(
            budget.applies(false),
            Budget::AfterRung {
                ends_at_ms: 127_000
            }
        );
        budget.in_place_started(8_000);
        assert_eq!(
            budget.applies(true),
            Budget::InPlace {
                ends_at_ms: 128_000
            },
            "an open episode comes before the failures after a rung"
        );
        assert!(budget.violations().is_empty());
    }

    /// A rung is a recovery of its own: it restarts the failure budget, and its attach says the
    /// refused mints before it are not the next failure's.
    #[test]
    fn a_rung_restarts_the_failure_budget_and_its_attach_is_marked() {
        let mut budget = RecoveryBudget::default();
        budget.rung_fired(21_000);
        assert!(budget.in_stall_recovery() && budget.rung_pending());
        assert!(
            !budget.failed(22_000, false),
            "a failure while the rung is pending"
        );
        assert_eq!(
            budget.applies(false),
            Budget::Rung {
                ends_at_ms: 141_000
            }
        );
        assert!(budget.attached(23_000), "the rung's own attach");
        assert!(!budget.rung_pending());
        assert!(!budget.failed(24_000, false));
        assert_eq!(
            budget.applies(false),
            Budget::AfterRung {
                ends_at_ms: 144_000
            }
        );
        assert!(!budget.attached(130_000), "not a rung's");
        budget.rung_fired(150_000);
        assert_eq!(
            budget.applies(false),
            Budget::Rung {
                ends_at_ms: 270_000
            }
        );
        assert!(budget.attached(151_000));
        assert!(!budget.failed(152_000, false));
        assert_eq!(
            budget.applies(false),
            Budget::AfterRung {
                ends_at_ms: 272_000
            },
            "the failure before the rung is not charged to the one after it"
        );
        assert!(budget.violations().is_empty());
    }

    /// The hold rule, at the boundary and through both entries: an attach that held a stable
    /// minute makes the next failure a new outage (the caller restarts the attempt count);
    /// one that held less shares the budget of the failures before it.
    #[test]
    fn an_attach_that_held_a_stable_minute_makes_the_next_failure_a_new_outage() {
        for in_place in [false, true] {
            for (held, new_outage) in [
                (STABLE_MS - 100, false),
                (STABLE_MS, true),
                (STABLE_MS + 100, true),
                (130_000, true),
                (600_000, true),
            ] {
                let mut budget = RecoveryBudget::default();
                budget.rung_fired(1_000);
                budget.attached(2_000);
                assert!(!budget.failed(3_000, false), "the first failure");
                budget.attached(4_000);
                let at = 4_000 + held;
                assert_eq!(
                    budget.failed(at, in_place),
                    new_outage,
                    "held {held}, in place {in_place}"
                );
                let expected = match (new_outage, in_place) {
                    (false, _) => Budget::AfterRung {
                        ends_at_ms: 3_000 + BUDGET_MS,
                    },
                    (true, false) => Budget::AfterRung {
                        ends_at_ms: at + BUDGET_MS,
                    },
                    // An in-place failure has the episode's own budget; the old one is over.
                    (true, true) => Budget::Attempts,
                };
                assert_eq!(budget.applies(false), expected, "held {held}, {in_place}");
                assert!(budget.violations().is_empty());
            }
        }
    }

    /// The engine's exhaustion is bounded from the first rung, however many times it comes.
    #[test]
    fn the_engines_exhaustions_are_bounded_from_the_first_rung() {
        let mut budget = RecoveryBudget::default();
        budget.rung_fired(21_000);
        budget.attached(21_500);
        for at in [59_000, 97_000, 135_000, 173_000] {
            budget.engine_exhausted(at);
            assert_eq!(
                budget.applies(false),
                Budget::Rung {
                    ends_at_ms: 141_000
                },
                "exhausted at {at}"
            );
            budget.attached(at + 1_000);
        }
        // With no rung before it, the exhaustion is where the bound starts.
        let mut budget = RecoveryBudget::default();
        budget.engine_exhausted(50_000);
        assert_eq!(
            budget.applies(false),
            Budget::Rung {
                ends_at_ms: 170_000
            }
        );
        assert!(budget.violations().is_empty());
    }

    /// Parking is of a pending rung re-attach, and a parked session is started again once.
    #[test]
    fn a_parked_session_is_started_again_once() {
        let mut budget = RecoveryBudget::default();
        assert!(!budget.unpark(1_000), "not parked");
        budget.rung_fired(21_000);
        budget.park();
        assert!(budget.parked() && budget.rung_pending());
        assert!(budget.unpark(200_000));
        assert!(!budget.parked());
        assert_eq!(
            budget.applies(false),
            Budget::Rung {
                ends_at_ms: 320_000
            },
            "a bound of its own"
        );
        budget.park();
        assert!(!budget.unpark(400_000), "once per stall recovery");
        assert!(budget.parked());
        assert!(budget.violations().is_empty());
        budget.stall_recovery_over();
        assert!(!budget.parked() && !budget.in_stall_recovery());
        budget.rung_fired(500_000);
        budget.park();
        assert!(budget.unpark(700_000), "a new stall recovery");
    }

    /// Unobserved time moves the stall recovery's clocks forward with it.
    #[test]
    fn unobserved_time_is_not_charged_to_a_stall_recovery() {
        let mut budget = RecoveryBudget::default();
        budget.rung_fired(21_000);
        budget.unobserved(600_000);
        assert_eq!(
            budget.applies(false),
            Budget::Rung {
                ends_at_ms: 741_000
            }
        );
        budget.attached(622_000);
        assert!(!budget.failed(623_000, false));
        budget.unobserved(600_000);
        assert_eq!(
            budget.applies(false),
            Budget::AfterRung {
                ends_at_ms: 1_343_000
            }
        );
        // And the bound the engine's exhaustions share moved too.
        budget.attached(1_224_000);
        budget.engine_exhausted(1_225_000);
        assert_eq!(
            budget.applies(false),
            Budget::Rung {
                ends_at_ms: 21_000 + 1_200_000 + BUDGET_MS
            }
        );
    }

    /// Ending a stall recovery leaves nothing behind, and leaves the in-place clock alone.
    #[test]
    fn a_stall_recovery_that_ends_leaves_only_the_in_place_clock() {
        let mut budget = RecoveryBudget::default();
        budget.in_place_started(1_000);
        budget.rung_fired(2_000);
        budget.attached(3_000);
        budget.failed(4_000, false);
        budget.stall_recovery_over();
        assert!(budget.violations().is_empty());
        assert!(budget.in_place_running());
        assert_eq!(
            budget.applies(true),
            Budget::InPlace {
                ends_at_ms: 121_000
            }
        );
        assert_eq!(budget.applies(false), Budget::Attempts);
    }

    #[test]
    fn the_invariants_name_what_cannot_be() {
        let parked_without_a_rung = RecoveryBudget {
            parked: true,
            ..RecoveryBudget::default()
        };
        assert_eq!(parked_without_a_rung.violations().len(), 1);
        let two_clocks = RecoveryBudget {
            stall_recovery: true,
            first_rung_ms: Some(1),
            rung_since_ms: Some(1),
            failure_started_ms: Some(2),
            ..RecoveryBudget::default()
        };
        assert_eq!(two_clocks.violations().len(), 1);
        let left_behind = RecoveryBudget {
            failure_started_ms: Some(2),
            ..RecoveryBudget::default()
        };
        assert_eq!(left_behind.violations().len(), 1);
    }
}
