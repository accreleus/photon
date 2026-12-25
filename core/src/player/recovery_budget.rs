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
//! | [`Budget::Rung`] | a stall-ladder rung's own re-attach is pending | [`BUDGET_MS`] after the rung (after the ladder's start, for a rebuild the engine's exhaustion asked for) | the session is parked: no more attempts, no `DELETE` |
//! | [`Budget::InPlace`] | an in-place signaling episode is open and its clock runs | [`BUDGET_MS`] after the episode's outage began | the stream fails |
//! | [`Budget::AfterRung`] | transport failures follow a rung | [`BUDGET_MS`] after the first of them | the stream fails |
//! | [`Budget::Attempts`] | none of the above | at `MAX_REATTACH_ATTEMPTS` | the stream fails |
//!
//! ## The two forgiveness rules
//!
//! Every clock this type owns ([`Clock`]) obeys both, because each rule is written once, over
//! all of them, and not at the places that start or read a clock:
//!
//! - **Hold** ([`RecoveryBudget::hold_rule`]). An attach that held for [`STABLE_MS`] before
//!   whatever takes the session off it (a failure, the engine's exhaustion) makes that a **new
//!   outage**: every clock that was running restarts there, and the counts start afresh.
//!   Outages closer together than that share their budgets, which is what still ends a path
//!   that is really dead.
//! - **Gap** ([`RecoveryBudget::unobserved`]). Time policy did not observe (more than
//!   `STALL_CLOCK_MAX_GAP_MS` between two heartbeats: the machine slept) is charged to no
//!   clock: every one moves forward by the gap, the attach's included, so a sleep is not a hold
//!   either. Time a heartbeat spends in its own requests is charged (`Player::observe_gap`).
//!
//! Five review rounds each found a clock one of the rules had not been applied to: they were
//! applied where a clock was started or read, and the next place was missed. A clock added to
//! [`Clock`] gets both by construction.
//!
//! The single recovery deadline that rungs, the engine's exhaustion and host loss would all
//! read against the contract's `E` is not this: it is the amendment 111 client unit (#232).
//! Nor is the cap on in-place episodes ([`super::signaling_episodes`]), which counts outages
//! and not time.

/// How long a timed budget lasts (`SIGNALING_REATTACH_BUDGET_MS`).
pub(crate) const BUDGET_MS: u64 = 120_000;

/// How long an attach must hold for what follows it to be a new outage, with budgets of its
/// own (`SIGNALING_STABLE_RESET_MS`).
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

/// The clocks: every point in time this type remembers. Both forgiveness rules run over
/// [`Clock::ALL`], so none can be left out of one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Clock {
    /// A rung's own re-attach is pending: what its bound is counted from.
    Rung,
    /// The outage an open in-place episode is timing. Not running with the episode open: its
    /// budget is put down (the session plays on an unconfirmed socket).
    InPlace,
    /// The transport failures after a rung.
    AfterRung,
    /// The stall ladder's start (its first rung): what the bound of the re-attaches the
    /// engine's exhaustions ask for is counted from.
    Ladder,
    /// The attach in force: what the hold rule measures.
    Attached,
    /// The pending rung re-attach reached its bound and is parked: nothing more is scheduled.
    Parked,
}

impl Clock {
    pub(crate) const ALL: [Clock; 6] = [
        Clock::Rung,
        Clock::InPlace,
        Clock::AfterRung,
        Clock::Ladder,
        Clock::Attached,
        Clock::Parked,
    ];
}

#[derive(Debug, Clone, Default)]
pub(crate) struct RecoveryBudget {
    /// When each clock started; `None`: not running. Indexed by `Clock as usize`.
    clocks: [Option<u64>; Clock::ALL.len()],
    /// A rung of the stall ladder has fired and the session has not played since.
    stall_recovery: bool,
    /// A parked session was started again with a whole bound (a picture that came back, or an
    /// engine that asked for signaling). Once per stall recovery; after that it is started
    /// again for one attempt at a time ([`Self::unpark`]).
    unparked: bool,
    /// The pending rung re-attach was started again for one attempt: `Some(true)` while that
    /// attempt is owed, `Some(false)` once it is scheduled. `None`: bounded by time.
    single_attempt: Option<bool>,
    /// The engine's exhaustions answered in this outage: the back-off of the re-attach each
    /// one asks for grows with them.
    exhaustions: u8,
}

impl RecoveryBudget {
    fn at(&self, clock: Clock) -> Option<u64> {
        self.clocks[clock as usize]
    }

    fn slot(&mut self, clock: Clock) -> &mut Option<u64> {
        &mut self.clocks[clock as usize]
    }

    /// **The one question.** Which budget bounds the attempt being scheduled now, and when it
    /// ends. `in_place_open`: an in-place signaling episode is open (`Player` owns that flag).
    pub(crate) fn applies(&self, in_place_open: bool) -> Budget {
        if let Some(since) = self.at(Clock::Rung) {
            return Budget::Rung {
                ends_at_ms: since.saturating_add(BUDGET_MS),
            };
        }
        if let Some(started) = self.at(Clock::InPlace).filter(|_| in_place_open) {
            return Budget::InPlace {
                ends_at_ms: started.saturating_add(BUDGET_MS),
            };
        }
        if let Some(started) = self.at(Clock::AfterRung) {
            return Budget::AfterRung {
                ends_at_ms: started.saturating_add(BUDGET_MS),
            };
        }
        Budget::Attempts
    }

    // --- the two rules, each written once --------------------------------------------

    /// **The hold rule.** The session is being taken off its attach at `now_ms` (a failure, or
    /// the engine's exhaustion). If that attach held for [`STABLE_MS`], this is a new outage:
    /// every clock that is running restarts at `now_ms`, and the counts start afresh. Returns
    /// whether it is one; the caller starts its own attempt count afresh then too.
    ///
    /// The attach's clock stops either way: nothing is attached after this.
    fn hold_rule(&mut self, now_ms: u64) -> bool {
        let held = self.attach_held(now_ms);
        *self.slot(Clock::Attached) = None;
        if held {
            for clock in Clock::ALL {
                if let Some(at) = self.slot(clock) {
                    *at = now_ms;
                }
            }
            self.exhaustions = 0;
        }
        held
    }

    /// **The gap rule.** `gap_ms` between two heartbeats was not observed: no clock is charged
    /// it. Every one moves forward by the gap, as `StallWatch` restarts its own across one.
    pub(crate) fn unobserved(&mut self, gap_ms: u64) {
        for clock in Clock::ALL {
            if let Some(at) = self.slot(clock) {
                *at = at.saturating_add(gap_ms);
            }
        }
    }

    // --- the stall ladder ------------------------------------------------------------

    /// A rung of the stall ladder fired at `now_ms`: a recovery of its own. It starts the
    /// failure budget afresh and is never charged it.
    pub(crate) fn rung_fired(&mut self, now_ms: u64) {
        self.hold_rule(now_ms);
        self.stall_recovery = true;
        self.slot(Clock::Ladder).get_or_insert(now_ms);
        *self.slot(Clock::Rung) = Some(now_ms);
        *self.slot(Clock::AfterRung) = None;
        *self.slot(Clock::Parked) = None;
        self.single_attempt = None;
    }

    /// The engine's own recovery ran out at `now_ms`, and policy answers with new peer
    /// connections. That re-attach is bounded from the ladder's start, not from now: an engine
    /// that exhausts again and again on a host that shows no frame is re-attached until
    /// [`BUDGET_MS`] after the ladder started, and then the session is parked. (The hold rule
    /// applies: a run that held a stable minute before it exhausted starts the ladder's bound
    /// there.) Returns how many exhaustions this outage has had, this one included: the
    /// back-off of the re-attach grows with them.
    pub(crate) fn engine_exhausted(&mut self, now_ms: u64) -> u8 {
        self.hold_rule(now_ms);
        self.stall_recovery = true;
        let ladder = *self.slot(Clock::Ladder).get_or_insert(now_ms);
        *self.slot(Clock::Rung) = Some(ladder);
        *self.slot(Clock::AfterRung) = None;
        self.single_attempt = None;
        self.exhaustions = self.exhaustions.saturating_add(1);
        self.exhaustions
    }

    /// The pending rung re-attach reached its bound at `now_ms`.
    pub(crate) fn park(&mut self, now_ms: u64) {
        self.slot(Clock::Parked).get_or_insert(now_ms);
        self.single_attempt = None;
    }

    /// Whether the pending rung re-attach may schedule an attempt at `now_ms`; if not it is to
    /// be parked, and one that is parked stays so whatever its clock says. By time, or by count when it was started again for one attempt: a bound in
    /// time cannot say "one", because the heartbeat's own requests take some of it.
    pub(crate) fn take_rung_attempt(&mut self, now_ms: u64, ends_at_ms: u64) -> bool {
        if self.parked() {
            return false;
        }
        match self.single_attempt.as_mut() {
            Some(owed) => std::mem::take(owed),
            None => now_ms < ends_at_ms,
        }
    }

    /// Start a parked session's re-attach again at `now_ms`; `false` if that is not due.
    ///
    /// The first time in a stall recovery it gets a bound of its own. Parked again, it is
    /// given one attempt once it has been parked for [`STABLE_MS`], and is parked again if
    /// that is refused. So a control plane that stays down is asked once a minute at most, and
    /// only while something says the re-attach may work; and one that comes back while the
    /// picture is moving is found, where the session used to stay parked over a moving
    /// picture for good (#213 gate 6).
    pub(crate) fn unpark(&mut self, now_ms: u64) -> bool {
        let Some(parked) = self.at(Clock::Parked) else {
            return false;
        };
        if self.unparked && now_ms.saturating_sub(parked) < STABLE_MS {
            return false;
        }
        self.single_attempt = self.unparked.then_some(true);
        self.unparked = true;
        *self.slot(Clock::Parked) = None;
        *self.slot(Clock::Rung) = Some(now_ms);
        true
    }

    /// A stall recovery is under way: a rung has fired and the session has not played since.
    pub(crate) fn in_stall_recovery(&self) -> bool {
        self.stall_recovery
    }

    /// A rung's own re-attach is pending (parked or not).
    pub(crate) fn rung_pending(&self) -> bool {
        self.at(Clock::Rung).is_some()
    }

    pub(crate) fn parked(&self) -> bool {
        self.at(Clock::Parked).is_some()
    }

    // --- attaches and failures -------------------------------------------------------

    /// An attach was made at `now_ms`. Returns whether it was a rung's own: the mints that
    /// attach was refused are then not attempts of whatever fails next.
    pub(crate) fn attached(&mut self, now_ms: u64) -> bool {
        let was_rung = self.slot(Clock::Rung).take().is_some();
        *self.slot(Clock::Parked) = None;
        self.single_attempt = None;
        *self.slot(Clock::Attached) = Some(now_ms);
        was_rung
    }

    /// A transport failure entered the ladder at `now_ms`, in place (`in_place`) or as a full
    /// drop. Returns whether it is a new outage (the hold rule): the caller starts the attempt
    /// count afresh then, or the back-off left from the failures before it delays every later
    /// re-attach and "held a minute" drifts.
    ///
    /// While a rung's own re-attach is pending nothing is attached to have held, and the rung
    /// is charged no failure: this changes nothing. In a stall recovery a full drop starts the
    /// failure budget if it is not running; an in-place failure has the episode's own, which
    /// `Player` starts ([`Self::in_place_started`]).
    pub(crate) fn failed(&mut self, now_ms: u64, in_place: bool) -> bool {
        if self.rung_pending() {
            return false;
        }
        let new_outage = self.hold_rule(now_ms);
        if self.stall_recovery && !in_place {
            self.slot(Clock::AfterRung).get_or_insert(now_ms);
        }
        new_outage
    }

    /// The stall recovery is over: the session plays, or its engine is gone. The in-place
    /// episode's clock is not part of it, nor is the attach in force.
    pub(crate) fn stall_recovery_over(&mut self) {
        let mut next = Self::default();
        for kept in [Clock::InPlace, Clock::Attached] {
            *next.slot(kept) = self.at(kept);
        }
        *self = next;
    }

    /// The engine was taken off its attach by something that is no failure of the path (it
    /// was stopped, or its host went away): nothing is attached to have held.
    pub(crate) fn detached(&mut self) {
        *self.slot(Clock::Attached) = None;
    }

    /// The attach in force has held for [`STABLE_MS`]: what takes the session off it now is a
    /// new outage (the hold rule's test, and the only place it is written).
    fn attach_held(&self, now_ms: u64) -> bool {
        self.at(Clock::Attached)
            .is_some_and(|at| now_ms.saturating_sub(at) >= STABLE_MS)
    }

    /// An attach is in force and has not held a stable minute yet: a failure now is still the
    /// outage it was made in, and is retried inside that outage's budgets. What the session
    /// model reads as "still trying" while attached.
    pub(crate) fn outage_open(&self, now_ms: u64) -> bool {
        self.at(Clock::Attached).is_some() && !self.attach_held(now_ms)
    }

    /// An attach is in force.
    pub(crate) fn attach_in_force(&self) -> bool {
        self.at(Clock::Attached).is_some()
    }

    // --- the in-place episode --------------------------------------------------------

    /// The outage an in-place episode times began at `now_ms`.
    pub(crate) fn in_place_started(&mut self, now_ms: u64) {
        *self.slot(Clock::InPlace) = Some(now_ms);
    }

    /// The in-place episode's clock is running.
    pub(crate) fn in_place_running(&self) -> bool {
        self.at(Clock::InPlace).is_some()
    }

    /// The episode closed, or its outage is over for the player while its socket is still
    /// unconfirmed: the budget is put down.
    pub(crate) fn in_place_over(&mut self) {
        *self.slot(Clock::InPlace) = None;
    }

    // --- invariants ------------------------------------------------------------------

    /// What must hold of this state whatever happened (`Player::check_invariants`).
    pub(crate) fn violations(&self) -> Vec<String> {
        let mut out = Vec::new();
        let running = |clock| self.at(clock).is_some();
        if self.parked() && !running(Clock::Rung) {
            out.push("parked without a rung re-attach pending".into());
        }
        if self.single_attempt.is_some() && (!running(Clock::Rung) || self.parked()) {
            out.push("one attempt counted with no rung re-attach pending".into());
        }
        if running(Clock::Rung) && !self.stall_recovery {
            out.push("a rung re-attach pending outside a stall recovery".into());
        }
        if running(Clock::Rung) && running(Clock::AfterRung) {
            out.push("a rung re-attach pending with the failure budget running".into());
        }
        if running(Clock::Rung) && running(Clock::Attached) {
            out.push("a rung re-attach pending with an attach in force".into());
        }
        if !self.stall_recovery
            && (running(Clock::AfterRung)
                || running(Clock::Ladder)
                || self.unparked
                || self.exhaustions > 0)
        {
            out.push("stall recovery state left behind after it ended".into());
        }
        if self.stall_recovery && !running(Clock::Ladder) {
            out.push("a stall recovery with no ladder start".into());
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A budget with exactly `clock` running since `since`, and the attach in force since
    /// `attached` (built directly: some of these states no sequence of calls reaches, and the
    /// rules are properties of the type, not of the sequences).
    fn with(clock: Clock, since: u64, attached: Option<u64>) -> RecoveryBudget {
        let mut budget = RecoveryBudget::default();
        *budget.slot(clock) = Some(since);
        if clock != Clock::Attached {
            *budget.slot(Clock::Attached) = attached;
        }
        budget
    }

    /// **The hold rule, for every clock.** An attach that held under a stable minute: the
    /// clock keeps its start (the same outage). One that held 60.1, 121 or 600 s: the clock
    /// restarts at the failure (a new outage). No clock is exempt.
    #[test]
    fn the_hold_rule_restarts_every_clock_and_only_after_a_stable_minute() {
        for clock in Clock::ALL {
            if clock == Clock::Attached {
                continue;
            }
            for (held, new_outage) in [
                (59_900u64, false),
                (STABLE_MS, true),
                (60_100, true),
                (121_000, true),
                (600_000, true),
            ] {
                let attached = 50_000;
                let now = attached + held;
                let mut budget = with(clock, 10_000, Some(attached));
                budget.exhaustions = 3;
                assert_eq!(budget.hold_rule(now), new_outage, "{clock:?}, held {held}");
                assert_eq!(
                    budget.at(clock),
                    Some(if new_outage { now } else { 10_000 }),
                    "{clock:?}, held {held}"
                );
                assert_eq!(budget.exhaustions, if new_outage { 0 } else { 3 });
                assert_eq!(
                    budget.at(Clock::Attached),
                    None,
                    "nothing is attached after"
                );
                // With nothing attached there is nothing to have held.
                assert!(!budget.hold_rule(now + 600_000), "{clock:?}");
            }
        }
    }

    /// **The gap rule, for every clock.** Unobserved time moves each one forward by the gap,
    /// the attach's too: a sleep is charged to no budget and is not a hold.
    #[test]
    fn the_gap_rule_moves_every_clock_forward() {
        for clock in Clock::ALL {
            let mut budget = with(clock, 10_000, None);
            budget.unobserved(600_000);
            assert_eq!(budget.at(clock), Some(610_000), "{clock:?}");
            for other in Clock::ALL {
                if other != clock {
                    assert_eq!(budget.at(other), None, "{clock:?} started {other:?}");
                }
            }
        }
        // All at once, and a sleep under an attach is not a hold.
        let mut budget = RecoveryBudget::default();
        for (index, clock) in Clock::ALL.into_iter().enumerate() {
            *budget.slot(clock) = Some(1_000 * (index as u64 + 1));
        }
        budget.unobserved(600_000);
        for (index, clock) in Clock::ALL.into_iter().enumerate() {
            assert_eq!(budget.at(clock), Some(600_000 + 1_000 * (index as u64 + 1)));
        }
        let mut budget = with(Clock::InPlace, 10_000, Some(20_000));
        budget.unobserved(600_000);
        assert!(
            !budget.hold_rule(625_000),
            "asleep under the attach, not held"
        );
        assert_eq!(budget.at(Clock::InPlace), Some(610_000));
    }

    /// The two rules through each way a failure enters, for each budget that can be running
    /// there: in place and as a full drop, inside a stall recovery and outside one.
    #[test]
    fn each_entry_applies_both_rules_to_the_budget_it_finds_running() {
        for in_place in [false, true] {
            for stall in [false, true] {
                for (held, new_outage) in [(59_900u64, false), (60_100, true), (600_000, true)] {
                    let mut budget = RecoveryBudget::default();
                    if stall {
                        budget.rung_fired(1_000);
                        budget.attached(1_500);
                        assert!(!budget.failed(2_000, false));
                    }
                    budget.in_place_started(3_000);
                    budget.attached(4_000);
                    let now = 4_000 + held;
                    assert_eq!(budget.failed(now, in_place), new_outage);
                    let case = format!("in place {in_place}, stall {stall}, held {held}");
                    assert_eq!(
                        budget.applies(true),
                        Budget::InPlace {
                            ends_at_ms: if new_outage { now } else { 3_000 } + BUDGET_MS
                        },
                        "{case}"
                    );
                    let after_rung = match (stall, new_outage) {
                        (false, _) => Budget::Attempts,
                        (true, false) => Budget::AfterRung {
                            ends_at_ms: 2_000 + BUDGET_MS,
                        },
                        (true, true) => Budget::AfterRung {
                            ends_at_ms: now + BUDGET_MS,
                        },
                    };
                    assert_eq!(budget.applies(false), after_rung, "{case}");
                    // The gap rule on what is running now.
                    budget.unobserved(600_000);
                    let Budget::InPlace { ends_at_ms } = budget.applies(true) else {
                        panic!("{case}");
                    };
                    assert_eq!(
                        ends_at_ms,
                        if new_outage { now } else { 3_000 } + BUDGET_MS + 600_000,
                        "{case}"
                    );
                    assert!(budget.violations().is_empty(), "{case}");
                }
            }
        }
    }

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
        assert!(budget.attached(6_000), "the rung's own attach");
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

    /// A rung is a recovery of its own: it restarts the failure budget, a failure while it is
    /// pending is not charged to it, and its attach says the refused mints before it are not
    /// the next failure's.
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

    /// The engine's exhaustions share the ladder's bound and are counted, until a run holds a
    /// stable minute: then the bound and the count start there.
    #[test]
    fn the_engines_exhaustions_share_the_ladders_bound_until_a_run_holds_a_minute() {
        let mut budget = RecoveryBudget::default();
        budget.rung_fired(21_000);
        budget.attached(21_500);
        let mut count = 0;
        for at in [59_000, 97_000, 135_000, 173_000] {
            count += 1;
            assert_eq!(budget.engine_exhausted(at), count, "exhausted at {at}");
            assert_eq!(
                budget.applies(false),
                Budget::Rung {
                    ends_at_ms: 141_000
                },
                "exhausted at {at}"
            );
            budget.attached(at + 1_000);
        }
        // A run that held 126 s before it exhausted: a new outage.
        assert_eq!(budget.engine_exhausted(300_000), 1);
        assert_eq!(
            budget.applies(false),
            Budget::Rung {
                ends_at_ms: 420_000
            }
        );
        // With no rung before it, the exhaustion is where the bound starts.
        let mut budget = RecoveryBudget::default();
        assert_eq!(budget.engine_exhausted(50_000), 1);
        assert_eq!(
            budget.applies(false),
            Budget::Rung {
                ends_at_ms: 170_000
            }
        );
        assert!(budget.violations().is_empty());
    }

    /// Parking is of a pending rung re-attach, and a parked session is started again.
    #[test]
    fn a_parked_session_is_started_again_once_whole_and_then_a_minute_at_a_time() {
        let mut budget = RecoveryBudget::default();
        assert!(!budget.unpark(1_000), "not parked");
        budget.rung_fired(21_000);
        budget.park(141_000);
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
        budget.park(320_000);
        budget.park(330_000);
        assert!(budget.parked());
        // Then one attempt, a minute after it was parked, and again a minute after that.
        for parked in [320_000, 380_500] {
            assert!(!budget.unpark(parked + STABLE_MS - 1), "parked {parked}");
            let now = parked + STABLE_MS;
            assert!(budget.unpark(now), "parked {parked}");
            // Whatever the heartbeat's own requests have taken by then.
            let ends = now + BUDGET_MS;
            assert!(budget.take_rung_attempt(now + 45_000, ends), "one attempt");
            assert!(
                !budget.take_rung_attempt(now + 45_000, ends),
                "and one only"
            );
            assert!(budget.violations().is_empty());
            budget.park(now + 500);
            assert!(!budget.take_rung_attempt(now + 1_000, ends), "parked");
        }
        budget.stall_recovery_over();
        assert!(!budget.parked() && !budget.in_stall_recovery());
        budget.rung_fired(500_000);
        budget.park(620_000);
        assert!(budget.unpark(700_000), "a new stall recovery");
        assert_eq!(
            budget.applies(false),
            Budget::Rung {
                ends_at_ms: 820_000
            },
            "whole again"
        );
    }

    /// Ending a stall recovery leaves the in-place clock and the attach alone, and nothing of
    /// the stall recovery behind; a detach that is no failure leaves nothing to have held.
    #[test]
    fn a_stall_recovery_that_ends_leaves_only_what_is_not_its_own() {
        let mut budget = RecoveryBudget::default();
        budget.in_place_started(1_000);
        budget.rung_fired(2_000);
        budget.attached(3_000);
        budget.failed(4_000, false);
        budget.attached(5_000);
        budget.engine_exhausted(6_000);
        budget.attached(7_000);
        budget.stall_recovery_over();
        assert!(budget.violations().is_empty());
        assert!(budget.in_place_running());
        assert_eq!(budget.at(Clock::Attached), Some(7_000));
        assert_eq!(
            budget.applies(true),
            Budget::InPlace {
                ends_at_ms: 121_000
            }
        );
        assert_eq!(budget.applies(false), Budget::Attempts);
        assert!(budget.outage_open(66_999) && !budget.outage_open(67_000));
        budget.detached();
        assert!(!budget.attach_in_force() && !budget.outage_open(8_000));
        assert!(
            !budget.failed(600_000, true),
            "nothing was attached to have held"
        );
    }

    #[test]
    fn the_invariants_name_what_cannot_be() {
        let parked_without_a_rung = with(Clock::Parked, 1, None);
        assert_eq!(parked_without_a_rung.violations().len(), 1);
        let mut two_clocks = with(Clock::Rung, 1, None);
        two_clocks.stall_recovery = true;
        *two_clocks.slot(Clock::Ladder) = Some(1);
        *two_clocks.slot(Clock::AfterRung) = Some(2);
        assert_eq!(two_clocks.violations().len(), 1);
        let left_behind = with(Clock::AfterRung, 2, None);
        assert_eq!(left_behind.violations().len(), 1);
        let mut pending_and_attached = with(Clock::Rung, 1, Some(2));
        pending_and_attached.stall_recovery = true;
        *pending_and_attached.slot(Clock::Ladder) = Some(1);
        assert_eq!(pending_and_attached.violations().len(), 1);
    }
}
