//! Invariants, checked on every step of seeded random walks and of exhaustive short ones.
//!
//! [`Watch`] is the checker. Every [`Run`] carries one, so every step of every test in this
//! module is checked: it sees the launch before and after the step and panics on a broken
//! invariant. [`corpus`] runs every walk and every scenario once and keeps what was observed
//! (each rule's exits, each end), which the structural tests then compare with what is declared.

use std::cell::RefCell;
use std::collections::HashSet;
use std::sync::OnceLock;

use crate::test_rng::Rng;

use super::*;

/// Where a step left the launch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum To {
    Stay,
    Go(StateKind),
    End(Outcome),
}

/// What a lap over a cycle edge costs (appendix, Cycle edges).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum Cost {
    /// A counted attempt, spent by this step: an attach, or a `4409` close.
    Attach,
    NotAssigned,
    /// The attach was counted when R.1 entered W or A.
    Prepaid,
    /// Once per launch: the one fresh transport token, or leaving WebTransport for good.
    Once,
    /// Time, under a deadline that is never re-armed.
    Time,
}

/// The cost of a rule's move along a cycle edge.
pub(super) fn cost(rule: Rule, from: StateKind, to: StateKind) -> Option<Cost> {
    use StateKind as S;
    Some(match (from, to, rule) {
        (S::P0, S::P1, Rule::P0_2 | Rule::P0_5) => Cost::Time,
        (S::P0, S::P2, Rule::P0_4) => Cost::Time,
        (S::P1, S::P0, Rule::P1_1) => Cost::Time,
        (S::P2, S::P0, Rule::P2_2) => Cost::Time,
        (S::H, S::M | S::R, Rule::H2) => Cost::Time,
        (S::M, S::H, Rule::M6) => Cost::Time,
        (S::M, S::R, Rule::M1) => Cost::Time,
        (S::M, S::R, Rule::M2 | Rule::M5 | Rule::M16) => Cost::Once,
        (S::R, S::H, Rule::X12 | Rule::R4 | Rule::R14) => Cost::Time,
        (S::R, S::M, Rule::R2) => Cost::Attach,
        (S::R, S::M, Rule::R14) => Cost::Time,
        (S::R, S::W | S::A, Rule::R1) => Cost::Attach,
        (S::W | S::A, S::H, Rule::W6 | Rule::A8) => Cost::NotAssigned,
        (S::W, S::M, Rule::W3 | Rule::W4 | Rule::W5 | Rule::W17) => Cost::Prepaid,
        (S::W, S::A, Rule::W1) => Cost::Prepaid,
        (S::A, S::M, Rule::A4 | Rule::A5 | Rule::A6 | Rule::A7) => Cost::Prepaid,
        (S::A, S::M | S::R, Rule::A14 | Rule::A15) => Cost::Once,
        _ => return None,
    })
}

/// The edges the appendix says lie on a cycle.
pub(super) fn on_a_cycle(from: StateKind, to: StateKind) -> bool {
    use StateKind as S;
    matches!(
        (from, to),
        (S::P0, S::P1 | S::P2)
            | (S::P1 | S::P2, S::P0)
            | (S::H, S::M | S::R)
            | (S::M, S::H | S::R)
            | (S::R, S::H | S::M | S::W | S::A)
            | (S::W, S::H | S::M | S::A)
            | (S::A, S::H | S::M | S::R)
    )
}

/// One end, as it was observed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) struct EndSeen {
    pub rule: Rule,
    pub outcome: Outcome,
    pub cause: Cause,
    pub released: bool,
    pub origin: Origin,
    pub event: EventKind,
}

/// What the walks observed.
#[derive(Debug, Default)]
pub(super) struct Corpus {
    /// Every (rule, from, to, a release was emitted) seen.
    pub steps: HashSet<(Rule, StateKind, To, bool)>,
    pub ends: HashSet<EndSeen>,
    pub walks: usize,
    pub stepped: usize,
    /// The longest a random walk stayed live, in awake time.
    pub longest_ms: Ms,
    /// How many live launches were left to `Tick` alone and checked against their deadline.
    pub left_alone: usize,
}

thread_local! {
    /// What this thread's runs have observed so far.
    static SEEN: RefCell<Corpus> = RefCell::new(Corpus::default());
}

/// This thread's observations.
pub(super) fn seen<T>(read: impl FnOnce(&mut Corpus) -> T) -> T {
    SEEN.with(|corpus| read(&mut corpus.borrow_mut()))
}

/// The invariants of one launch, across its steps.
#[derive(Debug, Clone)]
pub(super) struct Watch {
    releases: usize,
    admission_0: Option<Ms>,
    media_0: Option<Ms>,
    /// How often P2.2 sent the `POST` again.
    reposts: u32,
}

fn requests(list: &[Action]) -> usize {
    list.iter()
        .filter(|a| {
            matches!(
                a,
                Action::Post | Action::Poll { .. } | Action::Mint { .. } | Action::Discover
            )
        })
        .count()
}

fn has(list: &[Action], matches: impl Fn(&Action) -> bool) -> usize {
    list.iter().filter(|a| matches(a)).count()
}

impl Watch {
    /// Keep waiting and Check again are the player's choice to go on: what they re-arm is the
    /// new baseline for "never re-armed".
    pub fn reentered(&mut self, launch: &Launch) {
        self.admission_0 = launch.admission_deadline();
        self.media_0 = launch.media_deadline();
    }

    pub fn new(launch: &Launch) -> Watch {
        Watch {
            releases: 0,
            admission_0: launch.admission_deadline(),
            media_0: launch.media_deadline(),
            reposts: 0,
        }
    }

    /// Check every invariant on one step, and record what was seen.
    pub fn check(
        &mut self,
        before: &Launch,
        event: &Event,
        after: &Launch,
        done: &Actions,
        corpus: &mut Corpus,
    ) {
        let (from, to) = (done.from, done.to);
        let list = &done.list;
        let context = || {
            format!(
                "{} --{:?}--> {} by {}\nbefore {before:#?}\nactions {list:#?}",
                from.name(),
                event,
                to.name(),
                done.rule.id()
            )
        };
        macro_rules! check {
            ($cond:expr, $what:expr) => {
                assert!($cond, "{}\n{}", $what, context())
            };
        }

        // The one rule, by the table; a media event of a closed epoch is `Stale`.
        let stale = event.stamp().filter(|s| s.epoch != before.epoch());
        // So is a control answer about another session than the launch's.
        let foreign = match (about(event), before.id()) {
            (Some(of), Some(own)) => of != own,
            (Some(_), None) => true,
            (None, _) => false,
        };
        // And a guessed match is no match for a Press whose key the server honours.
        let honoured = before
            .press()
            .is_some_and(|p| p.key.is_some() && p.key_honoured);
        let guess = matches!(event, Event::Found { exact: false, .. }) && honoured;
        let kind = if (stale.is_some() || foreign) && from != StateKind::E {
            EventKind::Stale
        } else if guess {
            EventKind::NotFound
        } else {
            event.kind()
        };
        check!(done.rule == rule_for(from, kind), "the table's rule");
        check!(from == before.kind() && to == after.kind(), "from and to");
        check!(
            done.stale_epoch == stale.map(|s| s.epoch).filter(|_| from != StateKind::E),
            "a stale epoch is reported"
        );
        // E absorbs everything.
        if from == StateKind::E {
            check!(
                list.is_empty() && after == before,
                "an ended launch absorbs"
            );
        }
        check!(requests(list) <= 1, "one control request a step at most");

        // G1: releases come from X10, X11, K.1 and K.6's exact branch, and from nowhere else; so
        // no automatic give-up emits one. At most one a launch, and only for a session that
        // exists. A rejoin, or an adopted guess, is released only by `End`.
        let released: Vec<&str> = list
            .iter()
            .filter_map(|a| match a {
                Action::Release { id } => Some(id.as_str()),
                _ => None,
            })
            .collect();
        if !released.is_empty() {
            self.releases += released.len();
            check!(self.releases == 1, "one release per session at most");
            check!(!released[0].is_empty(), "the release names a session");
            match (done.rule, event) {
                (Rule::X10, Event::Cancel) => {
                    check!(before.origin() == Origin::Launch, "Cancel releases its own");
                    check!(before.id() == Some(released[0]), "the launch's session");
                }
                (Rule::X11, Event::End) => {
                    check!(before.id() == Some(released[0]), "the launch's session");
                }
                (Rule::K1, Event::LaunchCreated { record, .. }) => {
                    check!(record.id == released[0], "the POST's own answer");
                    check!(!record.state.is_ended(), "no release of an ended session");
                }
                (Rule::K6, Event::Found { record, exact }) => {
                    let keyed = before.press().is_some_and(|p| p.key.is_some());
                    check!(*exact && keyed, "only an exact match by key");
                    check!(record.id == released[0], "the matched session");
                    check!(!record.state.is_ended(), "no release of an ended session");
                }
                _ => check!(false, "a release from a rule that may not emit one"),
            }
        }
        let detached = has(list, |a| matches!(a, Action::Detach { .. }));
        if detached > 0 {
            check!(
                done.rule == Rule::X10 && before.origin() != Origin::Launch && released.is_empty(),
                "only Cancel on a session that is not this Press's detaches"
            );
        }

        // Playing needs a first frame on the open peer generation.
        if after.is_playing() && !before.is_playing() {
            let current =
                matches!(event, Event::FirstFrame { stamp } if stamp.epoch == before.epoch());
            check!(current, "Playing without a first frame of the open epoch");
            if matches!(done.rule, Rule::H5 | Rule::M8 | Rule::R7) {
                check!(
                    matches!(before.peers(), Peers::Built | Peers::Alive),
                    "a frame of kept peers needs peers that were not reported dead"
                );
            }
        }
        // Amendment 120: the wanted transport may follow the record until the first attach,
        // never for a rejoin; after that it only ever leaves WebTransport.
        if after.want() != before.want() && from != StateKind::P0 && from != StateKind::P2 {
            let left = before.want() == Transport::WebTransport;
            check!(
                left || (before.attaches() == 0 && before.origin() != Origin::Rejoin),
                "WebTransport came back"
            );
        }
        // The first offer is remembered from W.1 until the launch ends, and by nothing else.
        check!(
            after.offer_seen() == (before.offer_seen() || done.rule == Rule::W1),
            "the first offer is kept from W.1 on"
        );

        // Step order 5: every entry to C, or to E other than Playing, stops the engine, once.
        let stops = has(list, |a| matches!(a, Action::StopEngine));
        let entered = (to == StateKind::C || (to == StateKind::E && !after.is_playing()))
            && !matches!(from, StateKind::C | StateKind::E);
        check!(
            stops == usize::from(entered),
            "StopEngine on entry to C or E"
        );

        // D1: an attach goes out from R only, after a `running` record armed the media deadline.
        if has(list, |a| matches!(a, Action::Attach { .. })) > 0 {
            check!(done.rule == Rule::R14, "only R.14 attaches");
            check!(
                before.media_deadline().is_some(),
                "no attach before `running`"
            );
        }
        if has(list, |a| matches!(a, Action::Mint { .. })) > 0 {
            check!(from == StateKind::M, "only M mints");
            // One mint at a time: none goes out while one is in flight on the same route,
            // before its request limit has passed.
            if let (
                State::M {
                    kind: was,
                    in_flight: true,
                    next_at: due,
                    ..
                },
                State::M {
                    kind: is, next_at, ..
                },
            ) = (before.state(), after.state())
            {
                check!(
                    was != is || next_at - REQUEST_LIMIT_MS >= *due,
                    "a second mint while one is in flight"
                );
            }
        }
        // G2: the `POST` goes again once a launch at most, unless the server honours the key.
        if has(list, |a| *a == Action::Post) > 0 && done.rule == Rule::P2_2 {
            self.reposts += 1;
            let honoured = before
                .press()
                .is_some_and(|p| p.key.is_some() && p.key_honoured);
            check!(honoured || self.reposts <= REPOSTS, "a second re-POST");
        }
        // D8: offers are asked on attach, for a `pc` with no live peer. A kept video peer that
        // is alive is never asked; its dead audio peer is.
        let video = has(list, |a| *a == Action::AskForOffer { pc: Pc::Video });
        let audio = has(list, |a| *a == Action::AskForOffer { pc: Pc::Audio });
        if video + audio > 0 {
            check!(done.rule == Rule::R1, "offers are asked on attach");
        }
        if let (Rule::R1, Event::Attached { kept }) = (done.rule, event) {
            let webrtc = matches!(
                before.state(),
                State::R {
                    kind: TokenKind::Signaling
                }
            );
            let kept_video = kept.video && before.peers_alive();
            check!(
                video == usize::from(webrtc && !kept_video),
                "video is asked unless its live peer was kept"
            );
            check!(
                audio == usize::from(webrtc && !kept.audio),
                "audio is asked unless its live peer was kept"
            );
            check!(
                (to == StateKind::W) == (video == 1),
                "W waits for the video offer it asked for"
            );
        }

        // Budgets are counted, capped, and never handed back.
        check!(
            after.attaches() <= ATTACHES
                && after.closes_4409() <= NOT_ASSIGNED_CLOSES
                && after.refusals() <= REFUSAL_RETRIES + 1,
            "a budget over its limit"
        );
        check!(
            after.attaches() >= before.attaches()
                && after.closes_4409() >= before.closes_4409()
                && after.refusals() >= before.refusals()
                && after.epoch() >= before.epoch()
                && (after.wt_fresh_token_used() || !before.wt_fresh_token_used()),
            "a budget handed back"
        );
        // The two deadlines that pace the time-only cycles are never re-armed: the admission
        // deadline moves only by the `Retry-After` grace and by wakes, the media deadline only
        // by video holds and by wakes.
        match (self.admission_0, after.admission_deadline()) {
            (Some(first), Some(now)) => check!(
                now >= before.admission_deadline().unwrap_or(first)
                    && now <= first + ADMISSION_GRACE_CAP_MS + WAKE_PUSH_CAP_MS,
                "the admission deadline was re-armed"
            ),
            (first, now) => check!(first.is_some() == now.is_some(), "an admission deadline"),
        }
        match (before.media_deadline(), after.media_deadline()) {
            (Some(was), Some(now)) => {
                let first = *self.media_0.get_or_insert(was);
                check!(
                    now >= was
                        && now
                            <= first
                                + u64::from(REFUSAL_RETRIES) * VIDEO_HOLD_MS
                                + WAKE_PUSH_CAP_MS,
                    "the media deadline was re-armed"
                );
            }
            (Some(_), None) => check!(false, "the media deadline was disarmed"),
            (None, now) => self.media_0 = now,
        }

        // Q10: a live launch has a deadline armed, except where the driver's limit on the
        // `POST` is the bound.
        let driver_bound = matches!(
            after.state(),
            State::P0
                | State::K {
                    post_in_flight: true,
                    ..
                }
                | State::E(_)
        );
        check!(
            after.deadline().is_some() != driver_bound,
            "a live launch with no deadline"
        );

        // No lap over a cycle edge is free.
        if from != to && on_a_cycle(from, to) {
            let once = (after.wt_fresh_token_used() && !before.wt_fresh_token_used())
                || (before.want() == Transport::WebTransport && after.want() == Transport::WebRtc);
            match cost(done.rule, from, to) {
                Some(Cost::Attach) => {
                    check!(
                        after.attaches() == before.attaches() + 1,
                        "an attach is spent"
                    )
                }
                Some(Cost::NotAssigned) => check!(
                    after.closes_4409() == before.closes_4409() + 1,
                    "a 4409 is counted"
                ),
                Some(Cost::Once) => check!(once, "a once-per-launch move happened twice"),
                // W and A are entered through R.1 only, which counted the attach.
                Some(Cost::Prepaid) => check!(before.attaches() >= 1, "an attach was spent"),
                Some(Cost::Time) => {
                    let paced = match from {
                        StateKind::P0 | StateKind::P1 | StateKind::P2 => after.admission_deadline(),
                        _ => after.media_deadline(),
                    };
                    check!(paced.is_some(), "a time-paced lap with no deadline armed");
                }
                None => check!(false, "a cycle edge with no cost"),
            }
        }

        // What an end shows, and what it leaves behind.
        if to == StateKind::E && from != StateKind::E {
            let ended = after.ended().expect("ended");
            check!(ended.rule == done.rule, "the end names its rule");
            check!(
                ended.released != released.is_empty(),
                "the end says if it released"
            );
            let card = list.iter().find_map(|a| match a {
                Action::Publish(Notice::Card(card)) => Some(card),
                _ => None,
            });
            let toast = has(list, |a| matches!(a, Action::Publish(Notice::Toast(_)))) == 1;
            match ended.outcome {
                // The player's own end and the first frame need no card (G5).
                Outcome::Playing | Outcome::Detached => {
                    check!(card.is_none() && !toast, "nothing to show")
                }
                Outcome::UserCancel => {}
                Outcome::Rejected => check!(toast && card.is_none(), "a refusal keeps its toast"),
                _ => check!(
                    card.is_some_and(|c| !c.actions.is_empty()),
                    "an end that is not the player's own needs a card with an action"
                ),
            }
            if let Some(card) = card {
                check!(card.cause == ended.cause, "the card's cause");
                let needs_session = card.actions.iter().any(|a| {
                    matches!(
                        a,
                        CardAction::EndSession | CardAction::Rejoin | CardAction::KeepWaiting
                    )
                });
                check!(
                    !needs_session || (card.id.is_some() && ended.abandoned.is_some()),
                    "a card action with no session to act on"
                );
                check!(
                    !(ended.released && card.actions.contains(&CardAction::EndSession)),
                    "End session on a released session"
                );
                // No card offers an action that does nothing (the clock is not read for this).
                let clock = Clock {
                    awake_ms: 0,
                    wall_ms: 0,
                };
                // A session whose release is out is the exception: nothing follows it (G6).
                let released = ended.abandoned.as_ref().is_some_and(|left| left.released());
                if card.actions.contains(&CardAction::CheckAgain) && !released {
                    check!(
                        after.clone().check_again(clock).is_some() || ended.unconfirmed.is_some(),
                        "Check again with nothing to check"
                    );
                }
                if card.actions.contains(&CardAction::KeepWaiting) && !released {
                    check!(
                        after.clone().keep_waiting(clock).is_some(),
                        "Keep waiting with nothing to wait for"
                    );
                }
                check!(
                    card.claim != Claim::NoSession
                        || (after.id().is_none() && ended.unconfirmed.is_none()),
                    "a card that claims no session, for a launch that may have one"
                );
            }
            let follows = has(list, |a| matches!(a, Action::Follow { .. }));
            check!(
                follows == usize::from(ended.abandoned.is_some()),
                "an abandoned launch is followed"
            );
            check!(
                ended.abandoned.is_none() || (ended.outcome == Outcome::GaveUp && !ended.released),
                "only a give-up leaves a session behind"
            );
            // G2, G6: a Press to reconcile, or a session to follow, never both; and no Press
            // is kept beside a session the launch knows.
            check!(
                ended.unconfirmed.is_none() || (ended.abandoned.is_none() && after.id().is_none()),
                "a kept Press beside a known session"
            );
            corpus.ends.insert(EndSeen {
                rule: done.rule,
                outcome: ended.outcome,
                cause: ended.cause,
                released: ended.released,
                origin: before.origin(),
                event: event.kind(),
            });
        }

        let seen = match (from == to, after.ended()) {
            (false, Some(ended)) => To::End(ended.outcome),
            (false, None) => To::Go(to),
            (true, _) => To::Stay,
        };
        corpus
            .steps
            .insert((done.rule, from, seen, !released.is_empty()));
        corpus.stepped += 1;
    }
}

/// Left to `Tick` alone, a live launch leaves its state by its deadline: every live state has a
/// bounded exit. Where the bound is the driver's (P0, K with the `POST` in flight) there is no
/// deadline, and the walk's driver keeps that bound itself.
pub(super) fn left_alone_it_leaves(run: &Run) {
    let Some(deadline) = run.launch.deadline() else {
        return;
    };
    let mut run = run.clone();
    let from = run.kind();
    while run.kind() == from {
        assert!(
            run.clock.awake_ms <= deadline + 2_000,
            "{} outlived its deadline {deadline} by Tick alone: {:#?}",
            from.name(),
            run.launch
        );
        run.tick_after(1_000);
    }
    seen(|corpus| corpus.left_alone += 1);
}

fn pick<T: Copy>(rng: &mut Rng, items: &[T]) -> T {
    items[rng.below(items.len())]
}

/// An event of a kind with a random payload: any record state, either token, stale stamps.
fn make(rng: &mut Rng, run: &Run, kind: EventKind) -> Event {
    use EventKind as K;
    use RecordState as S;
    let now = run.clock.awake_ms;
    let any_record = |rng: &mut Rng, states: &[RecordState]| Record {
        state: pick(rng, states),
        transport: pick(
            rng,
            &[
                Served::WebRtc,
                Served::WebRtc,
                Served::WebTransport,
                Served::Unplayable,
            ],
        ),
        start_timeout_s: pick(rng, &[None, Some(10), Some(90), Some(u64::MAX)]),
        assign_timeout_s: pick(rng, &[None, None, Some(100), Some(u64::MAX)]),
        ..record(S::Pending)
    };
    let waiting = [S::Pending, S::Assigned, S::Starting, S::Unknown];
    let ended = [S::Stopping, S::Stopped, S::Failed];
    let first = [
        S::Pending,
        S::Assigned,
        S::Starting,
        S::Unknown,
        S::Running,
        S::Running,
        S::Running,
        S::Stopped,
    ];
    let stamp = Stamp {
        epoch: match rng.below(8) {
            0 => run.launch.epoch().wrapping_sub(1),
            1 => run.launch.epoch() + 1,
            _ => run.launch.epoch(),
        },
        queued_awake_ms: now.saturating_sub(rng.below(3_000) as Ms),
    };
    let silence = Silence {
        sent_awake_ms: now.saturating_sub(rng.below(12_000) as Ms),
        cause: pick(
            rng,
            &[
                SilenceCause::Certificate,
                SilenceCause::Unreachable,
                SilenceCause::Timeout,
                SilenceCause::Timeout,
            ],
        ),
    };
    let retry_after_ms = rng.chance(2).then(|| rng.below(200_000) as Ms);
    let token = |rng: &mut Rng, wanted: TokenKind| {
        let other = match wanted {
            TokenKind::Signaling => TokenKind::Transport,
            TokenKind::Transport => TokenKind::Signaling,
        };
        run.token(if rng.chance(7) { other } else { wanted })
    };
    match kind {
        K::LaunchCreated => Event::LaunchCreated {
            record: any_record(rng, &first),
            signaling: (!rng.chance(10)).then(|| run.token(TokenKind::Signaling)),
            transport: rng.chance(2).then(|| run.token(TokenKind::Transport)),
        },
        K::LaunchRetryable => Event::LaunchRetryable {
            refusal: answer(503, "capacity_exhausted"),
            retry_after_ms,
        },
        K::LaunchNotSent => Event::LaunchNotSent {
            cause: silence.cause,
        },
        K::RecordWaiting => Event::RecordWaiting {
            record: any_record(rng, &waiting),
        },
        K::RecordRunning => Event::RecordRunning {
            record: any_record(rng, &[S::Running]),
        },
        K::RecordEnded => Event::RecordEnded {
            record: any_record(rng, &ended),
        },
        K::Stateless => Event::Stateless {
            id: ID.to_owned(),
            answer: answer(503, "unavailable"),
            retry_after_ms,
        },
        K::Unanswered => Event::Unanswered {
            id: ID.to_owned(),
            of: pick(
                rng,
                &[
                    Asked::Read,
                    Asked::Mint(TokenKind::Signaling),
                    Asked::Mint(TokenKind::Transport),
                ],
            ),
            silence,
        },
        K::MintToken => Event::MintToken {
            id: ID.to_owned(),
            token: token(rng, run.launch.want().token()),
        },
        K::MintRetry => Event::MintRetry {
            id: ID.to_owned(),
            error: answer(503, "agent_not_connected"),
            route: token(rng, run.launch.want().token()).kind,
            retry_after_ms,
        },
        K::MintNotReconnectable => Event::MintNotReconnectable {
            error: answer(409, "conflict"),
            route: pick(
                rng,
                &[
                    TokenKind::Signaling,
                    TokenKind::Signaling,
                    TokenKind::Transport,
                ],
            ),
            id: pick(rng, &[ID, ID, ID, "another-session"]).to_owned(),
        },
        K::Found => Event::Found {
            record: any_record(rng, &first),
            exact: rng.chance(2),
        },
        K::DiscoveryFailed => Event::DiscoveryFailed {
            silence: rng.chance(2).then_some(silence),
        },
        K::Attached => Event::Attached {
            kept: Kept {
                video: rng.chance(2),
                audio: rng.chance(2),
            },
        },
        K::SocketOpen => Event::SocketOpen { stamp },
        K::OfferSeen => Event::OfferSeen { stamp },
        K::VideoConnected => Event::VideoConnected { stamp },
        K::Decoded => Event::Decoded { stamp },
        K::FirstFrame => Event::FirstFrame { stamp },
        K::PeersLost => Event::PeersLost { stamp },
        K::Unplayable => Event::Unplayable { stamp },
        K::WtRetryable => Event::WtRetryable {
            cause: pick(rng, &[WtRetry::AuthFailed, WtRetry::StreamLost]),
            stamp,
        },
        K::WtFallback => Event::WtFallback {
            reason: pick(
                rng,
                &[
                    FallbackReason::DeadlinePassed,
                    FallbackReason::RetryBudgetSpent,
                    FallbackReason::ConnectFailed,
                    FallbackReason::Internal,
                ],
            ),
            stamp,
        },
        // Closes and takeover answers come from closed epochs too.
        other => restamp(run.sample(other), stamp),
    }
}

/// The events that end a launch, or move it on, from most states. A calm walk leaves them out, so
/// its launch is held for as long as the machine will hold it.
fn hurries(kind: EventKind) -> bool {
    use EventKind as K;
    matches!(
        kind,
        K::LaunchFinal
            | K::LaunchNotSent
            | K::RecordEnded
            | K::Gone
            | K::Unanswered
            | K::DiscoveryFailed
            | K::Found
            | K::MintNotReconnectable
            | K::FirstFrame
            | K::SessionClosed
            | K::HostBye
            | K::Cancel
            | K::Unauthorized
            | K::UpdateRequired
    )
}

/// What a driver would plausibly send a launch in this state, weighted towards progress so the
/// walks get deep, with the ends and the oddities mixed in.
fn likely(rng: &mut Rng, run: &Run, calm: bool, wedged: bool) -> Event {
    use EventKind as K;
    let menu: &[(K, usize)] = match run.kind() {
        StateKind::P0 => &[
            (K::LaunchCreated, 8),
            (K::LaunchRetryable, 4),
            (K::LaunchFinal, 1),
            (K::LaunchUnknown, 4),
            (K::LaunchNotSent, 3),
        ],
        StateKind::P1 => &[(K::Minor, 20), (K::Cancel, 1), (K::Resumed, 1)],
        StateKind::P2 => &[
            (K::Found, 3),
            (K::NotFound, 8),
            (K::DiscoveryFailed, 3),
            (K::Cancel, 1),
        ],
        StateKind::H => &[
            (K::RecordWaiting, 12),
            (K::RecordRunning, 8),
            (K::Unanswered, 3),
            (K::Stateless, 3),
            (K::RecordEnded, 1),
            (K::LegacyHostLost, 1),
            (K::FirstFrame, 2),
            (K::PeersLost, 1),
            (K::Resumed, 1),
        ],
        StateKind::M => &[
            (K::MintToken, 12),
            (K::MintRetry, 6),
            (K::Unanswered, 3),
            (K::MintNotReconnectable, 1),
            (K::MintTransportUnavailable, 2),
            (K::RecordRunning, 3),
            (K::RecordWaiting, 2),
            (K::FirstFrame, 2),
            (K::HostAway, 1),
            (K::PeersLost, 1),
            (K::VideoRefused, 2),
            (K::SessionClosed, 1),
            (K::Resumed, 1),
        ],
        StateKind::R => &[
            (K::Attached, 14),
            (K::AttachFailed, 4),
            (K::RecordRunning, 2),
            (K::RecordWaiting, 1),
            (K::FirstFrame, 2),
            (K::VideoRefused, 2),
            (K::HostAway, 1),
            (K::Resumed, 2),
        ],
        StateKind::W => &[
            (K::SocketOpen, 6),
            (K::OfferSeen, 8),
            (K::SocketLost, 3),
            (K::NotAssigned, 2),
            (K::HostAway, 1),
            (K::LegacyHostLost, 1),
            (K::VideoConnected, 2),
            (K::Decoded, 1),
            (K::FirstFrame, 1),
            (K::PeersLost, 1),
            (K::HostBye, 1),
            (K::SessionClosed, 1),
            (K::RecordRunning, 3),
            (K::Resumed, 1),
        ],
        StateKind::A => &[
            (K::VideoConnected, 6),
            (K::Decoded, 6),
            (K::FirstFrame, 3),
            (K::SocketLost, 4),
            (K::PeersLost, 2),
            (K::NotAssigned, 2),
            (K::VideoRefused, 4),
            (K::WtRetryable, 3),
            (K::WtFallback, 3),
            (K::HostAway, 1),
            (K::HostBye, 1),
            (K::SessionClosed, 1),
            (K::RecordRunning, 3),
            (K::Minor, 2),
            (K::Resumed, 1),
        ],
        StateKind::C => &[
            (K::RecordEnded, 2),
            (K::RecordRunning, 3),
            (K::RecordWaiting, 1),
            (K::Stateless, 3),
            (K::Unanswered, 3),
            (K::Gone, 1),
        ],
        StateKind::K => &[
            (K::LaunchCreated, 2),
            (K::LaunchRetryable, 1),
            (K::LaunchFinal, 1),
            (K::LaunchNotSent, 1),
            (K::LaunchUnknown, 4),
            (K::Found, 2),
            (K::NotFound, 6),
            (K::DiscoveryFailed, 2),
            (K::Unauthorized, 1),
            (K::UpdateRequired, 1),
        ],
        StateKind::E => &[(K::Tick, 1)],
    };
    let total: usize = menu.iter().map(|(_, weight)| weight).sum();
    loop {
        let mut at = rng.below(total);
        let &(kind, _) = menu
            .iter()
            .find(|(_, weight)| {
                let here = at < *weight;
                at = at.saturating_sub(*weight);
                here
            })
            .expect("the weights cover the draw");
        // A wedged server never reaches `running` either.
        let skipped = (calm && hurries(kind)) || (wedged && kind == EventKind::RecordRunning);
        if !skipped {
            return make(rng, run, kind);
        }
    }
}

/// A launch nothing ends by hand is over within this much awake time: the admission deadline
/// with its grace, each waiting state's ceiling once, the media deadline with its holds, and
/// slack for the wake pushes and the walk's own step.
const LIVE_AT_MOST_MS: Ms = 5_000_000;

/// A walk's driver keeps the one promise the attach budget rests on: `Attached` and
/// `AttachFailed` answer an `Attach` the machine asked for, and nothing else. (The count is
/// checked where an attach is asked, M.16 and R.14, so an answer nobody asked for would pass it.)
struct Driver {
    attach_asked: bool,
}

impl Driver {
    fn send(&mut self, run: &mut Run, event: Event) {
        let answers = matches!(event.kind(), EventKind::Attached | EventKind::AttachFailed);
        let event = if answers && !(self.attach_asked && run.kind() == StateKind::R) {
            Event::Minor
        } else {
            event
        };
        let done = run.ev(event);
        let asked = done.list.iter().any(|a| matches!(a, Action::Attach { .. }));
        self.attach_asked = asked || (self.attach_asked && !answers && run.kind() == StateKind::R);
    }
}

/// One random walk: a driver that ticks every heartbeat, answers the `POST` inside its limit,
/// sleeps now and then, and otherwise sends what [`likely`] or pure chance picks.
fn walk(seed: u64) {
    let mut rng = Rng::new(seed);
    // One walk in four is calm: nothing ends it but the machine's own deadlines.
    let calm = seed.is_multiple_of(4);
    // And one in sixteen has a server that never reaches `running`: the ceilings end it.
    let wedged = seed.is_multiple_of(16);
    let mut run = match rng.below(5) {
        0 | 1 => Run::rejoin(),
        _ => Run::launch_with(press(rng.chance(2), !rng.chance(4))),
    };
    let mut driver = Driver {
        attach_asked: false,
    };
    let started = run.clock.awake_ms;
    let mut posted = started;
    while run.kind() != StateKind::E {
        let live = run.clock.awake_ms - started;
        assert!(
            live <= LIVE_AT_MOST_MS,
            "seed {seed}: live after {live} ms\n{:#?}\n{}",
            run.launch,
            run.ids()
        );
        run.pass(pick(
            &mut rng,
            &[0, 50, 250, 500, 500, 1_000, 1_000, 2_000, 5_000, 10_000],
        ));
        if !calm && rng.chance(40) {
            // A sleep: the wall clock runs, awake time does not (Q1), then `Resumed`.
            run.asleep(pick(&mut rng, &[20_000, 600_000]));
            driver.send(&mut run, Event::Resumed);
        }
        let in_flight = matches!(
            run.launch.state(),
            State::P0
                | State::K {
                    post_in_flight: true,
                    ..
                }
        );
        let before = run.actions.len();
        if in_flight && run.clock.awake_ms - posted >= POST_LIMIT_MS {
            // The driver's limit on the `POST`: an answer always arrives.
            let kind = pick(
                &mut rng,
                &[
                    EventKind::LaunchCreated,
                    EventKind::LaunchRetryable,
                    EventKind::LaunchUnknown,
                    EventKind::LaunchNotSent,
                ],
            );
            let event = make(&mut rng, &run, kind);
            driver.send(&mut run, event);
        }
        for _ in 0..rng.below(3) {
            let mut event = if !calm && rng.chance(8) {
                let kind = pick(&mut rng, EventKind::ALL);
                make(&mut rng, &run, kind)
            } else {
                likely(&mut rng, &run, calm, wedged)
            };
            if let (true, Event::RecordWaiting { record }) = (wedged, &mut event) {
                // It walks its waiting states in order and sits in each nearly to its ceiling.
                let live = run.clock.awake_ms - started;
                (
                    record.state,
                    record.start_timeout_s,
                    record.assign_timeout_s,
                ) = match live {
                    0..=279_999 => (RecordState::Assigned, None, None),
                    280_000..=1_179_999 => (RecordState::Starting, Some(u64::MAX), None),
                    _ => (RecordState::Unknown, None, None),
                };
            }
            driver.send(&mut run, event);
        }
        driver.send(&mut run, Event::Tick);
        if run.actions[before..].contains(&Action::Post) {
            posted = run.clock.awake_ms;
        }
        if rng.chance(25) {
            left_alone_it_leaves(&run);
        }
    }
    seen(|corpus| {
        corpus.walks += 1;
        corpus.longest_ms = corpus.longest_ms.max(run.clock.awake_ms - started);
    });
}

/// Every state, then every event, then every event again, a second apart: all 11 by 47 by 47
/// two-step walks from the ordinary way into each state, for a launch and for a rejoin.
fn exhaustive_pairs() {
    let mut starts: Vec<Run> = StateKind::ALL.iter().map(|&k| Run::reach(k)).collect();
    let with_id = [
        StateKind::H,
        StateKind::M,
        StateKind::R,
        StateKind::W,
        StateKind::A,
        StateKind::C,
    ];
    starts.extend(with_id.iter().map(|&k| Run::reach_rejoined(k)));
    for start in &starts {
        left_alone_it_leaves(start);
        for &first in EventKind::ALL {
            let mut one = start.clone();
            one.pass(1_000);
            one.ev(one.sample(first));
            left_alone_it_leaves(&one);
            for &second in EventKind::ALL {
                let mut two = one.clone();
                two.pass(1_000);
                two.ev(two.sample(second));
            }
        }
        seen(|corpus| corpus.walks += 1);
    }
}

pub(super) const RANDOM_WALKS: u64 = 8_000;

/// Every walk and every scenario, run once on one thread for all the tests that read it.
pub(super) fn corpus() -> &'static Corpus {
    static CORPUS: OnceLock<Corpus> = OnceLock::new();
    CORPUS.get_or_init(|| {
        SEEN.take();
        exhaustive_pairs();
        for seed in 1..=RANDOM_WALKS {
            walk(seed);
        }
        super::scenarios::every_scenario();
        SEEN.take()
    })
}

#[test]
fn the_walks_keep_every_invariant() {
    // `Watch` panics on the first broken invariant, so reaching here is the result. The counts
    // say the walks were not empty.
    let corpus = corpus();
    assert_eq!(corpus.walks as u64, RANDOM_WALKS + 17);
    assert!(corpus.stepped > 1_000_000, "{} steps", corpus.stepped);
    assert!(
        corpus.left_alone > 5_000,
        "{} left alone",
        corpus.left_alone
    );
    assert!(
        corpus.longest_ms > 1_200_000 && corpus.longest_ms <= LIVE_AT_MOST_MS + 15_000,
        "the longest walk was live for {} ms",
        corpus.longest_ms
    );
}

#[test]
fn no_automatic_give_up_emits_a_release() {
    let corpus = corpus();
    let released: Vec<&EndSeen> = corpus.ends.iter().filter(|end| end.released).collect();
    assert!(!released.is_empty());
    for end in released {
        assert!(
            matches!(end.rule, Rule::X10 | Rule::X11 | Rule::K1 | Rule::K6),
            "{end:?}"
        );
        assert_eq!(end.outcome, Outcome::UserCancel, "{end:?}");
    }
    // Every give-up, server end, takeover and rejection was seen, and none released.
    for outcome in [
        Outcome::GaveUp,
        Outcome::ServerEnd,
        Outcome::TakenOver,
        Outcome::Rejected,
        Outcome::Detached,
        Outcome::Playing,
    ] {
        let seen: Vec<&EndSeen> = corpus
            .ends
            .iter()
            .filter(|e| e.outcome == outcome)
            .collect();
        assert!(!seen.is_empty(), "{outcome:?} was never reached");
        assert!(seen.iter().all(|end| !end.released), "{outcome:?} released");
    }
    // Nor does any step that is not an end.
    assert!(corpus
        .steps
        .iter()
        .all(|(_, _, to, released)| !released || *to == To::End(Outcome::UserCancel)));
}

#[test]
fn a_rejoin_is_released_only_by_end() {
    let corpus = corpus();
    for origin in [Origin::Rejoin, Origin::Adopted] {
        let ends: Vec<&EndSeen> = corpus.ends.iter().filter(|e| e.origin == origin).collect();
        assert!(ends.iter().any(|e| e.released), "{origin:?}: End was seen");
        assert!(ends.iter().any(|e| e.outcome == Outcome::Detached));
        for end in ends.iter().filter(|e| e.released) {
            assert_eq!(
                (end.rule, end.event),
                (Rule::X11, EventKind::End),
                "{end:?}"
            );
        }
        for end in ends.iter().filter(|e| e.event == EventKind::Cancel) {
            assert_eq!(end.outcome, Outcome::Detached, "{end:?}");
        }
    }
}

#[test]
fn playing_is_reached_by_a_first_frame_only() {
    let corpus = corpus();
    let playing: HashSet<Rule> = corpus
        .ends
        .iter()
        .filter(|end| end.outcome == Outcome::Playing)
        .map(|end| {
            assert_eq!(end.event, EventKind::FirstFrame, "{end:?}");
            end.rule
        })
        .collect();
    assert_eq!(
        playing,
        HashSet::from([Rule::H5, Rule::M8, Rule::R7, Rule::W10, Rule::A3])
    );
}

#[test]
fn a_frame_of_a_closed_epoch_never_plays() {
    for kind in [
        StateKind::H,
        StateKind::M,
        StateKind::R,
        StateKind::W,
        StateKind::A,
    ] {
        let mut run = Run::reach(kind);
        for epoch in [run.launch.epoch() + 1, run.launch.epoch().wrapping_sub(1)] {
            let stamp = Stamp {
                epoch,
                queued_awake_ms: run.clock.awake_ms,
            };
            let done = run.ev(Event::FirstFrame { stamp });
            assert_eq!((done.rule, done.stale_epoch), (Rule::X1, Some(epoch)));
            assert_eq!(run.kind(), kind);
        }
    }
}
