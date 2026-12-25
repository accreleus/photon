//! The structural checks the ADR's reviewers ran by throwaway script, kept: what each rule may
//! do is declared here once, compared with the appendix's `Next` column and with what the walks
//! observed, and then the graph is checked: bounded exits, no free cycle, every end shown.

use std::collections::{BTreeMap, BTreeSet, HashSet};

use super::appendix;
use super::walks::{corpus, cost, on_a_cycle, Cost, To};
use super::*;

type End = (Outcome, Cause, bool);

/// What a rule may do: stay, move to these states, or end in these ways (outcome, the cause
/// shown, whether the release is emitted).
struct Declared {
    stay: bool,
    go: Vec<StateKind>,
    ends: Vec<End>,
}

fn d(stay: bool, go: &[StateKind], ends: &[End]) -> Declared {
    Declared {
        stay,
        go: go.to_vec(),
        ends: ends.to_vec(),
    }
}

const fn gave_up(cause: Cause) -> End {
    (Outcome::GaveUp, cause, false)
}

const PLAYING: End = (Outcome::Playing, Cause::Playing, false);
const CANCELLED: End = (Outcome::UserCancel, Cause::UserCancel, false);
const RELEASED: End = (Outcome::UserCancel, Cause::UserCancel, true);
const DETACHED: End = (Outcome::Detached, Cause::Detached, false);
const SERVER_END: End = (Outcome::ServerEnd, Cause::ServerEnd, false);
const REJECTED: End = (Outcome::Rejected, Cause::Rejected, false);
const TRUST: End = gave_up(Cause::Trust);
const LOST_CONTACT: End = gave_up(Cause::LostContact);
const UNPLAYABLE: End = gave_up(Cause::Unplayable);
const ABANDONED: End = gave_up(Cause::TakeoverAbandoned);
const REFUSED: End = gave_up(Cause::TakeoverRefused);
const MEDIA: End = gave_up(Cause::CouldNotConnect(Stage::MediaDeadline));
const LADDER: End = gave_up(Cause::CouldNotConnect(Stage::Ladder));
const NOT_ASSIGNED: End = gave_up(Cause::CouldNotConnect(Stage::NotAssigned));
const STILL_LIVE: End = gave_up(Cause::HostClosed(Read::Live));

fn declared(rule: Rule) -> Declared {
    use Rule::*;
    use StateKind as S;
    match rule {
        Default(_) | X1 | X2 | X9 => d(true, &[], &[]),
        X3 => d(false, &[], &[gave_up(Cause::UpdateRequired)]),
        X4 => d(false, &[], &[gave_up(Cause::SignIn)]),
        X5 => d(false, &[], &[SERVER_END]),
        X6 => d(false, &[], &[(Outcome::ServerEnd, Cause::Gone, false)]),
        X7 => d(false, &[], &[(Outcome::TakenOver, Cause::TakenOver, false)]),
        X8 => d(false, &[], &[gave_up(Cause::AccessRefused)]),
        X10 => d(true, &[S::K], &[CANCELLED, RELEASED, DETACHED]),
        X11 => d(true, &[S::K], &[CANCELLED, RELEASED]),
        X12 => d(true, &[S::H], &[]),
        X13 => d(true, &[S::C], &[]),

        P0_1 => d(false, &[S::H, S::R, S::M], &[SERVER_END]),
        P0_2 | P0_5 => d(false, &[S::P1], &[]),
        P0_3 => d(false, &[], &[REJECTED]),
        P0_4 => d(false, &[S::P2], &[gave_up(Cause::NothingToCompare)]),
        P0_6 => d(true, &[], &[]),
        P1_1 => d(
            true,
            &[S::P0],
            &[
                REJECTED,
                gave_up(Cause::NotSent),
                gave_up(Cause::Unconfirmed),
            ],
        ),
        P2_1 => d(false, &[S::H, S::M], &[SERVER_END]),
        P2_2 => d(true, &[S::P0], &[]),
        P2_3 => d(true, &[], &[]),
        P2_4 => d(
            true,
            &[],
            &[TRUST, LOST_CONTACT, gave_up(Cause::Unconfirmed)],
        ),

        H1 | H3 | H4 | H6 | H8 | H9 | M17 | M18 | R15 | R16 => d(true, &[], &[]),
        H2 => d(false, &[S::R, S::M], &[]),
        H5 | M8 | R7 => d(true, &[], &[PLAYING]),
        H7 => d(
            true,
            &[],
            &[
                TRUST,
                LOST_CONTACT,
                gave_up(Cause::NoRecord),
                gave_up(Cause::ServerStalled),
                MEDIA,
            ],
        ),

        M1 => d(false, &[S::R], &[]),
        M2 => d(
            true,
            &[S::R],
            &[gave_up(Cause::CouldNotConnect(Stage::Mint))],
        ),
        M3 | M7 | M9 | M10 | M11 => d(true, &[], &[]),
        M5 => d(true, &[S::R], &[]),
        M4 => d(true, &[S::C], &[]),
        M12 | R11 | W7 | W8 | A9 | A13 => d(false, &[S::C], &[]),
        M6 | R4 => d(false, &[S::H], &[]),
        M13 | R12 | A10 => d(true, &[], &[REFUSED]),
        M14 | R13 | A11 => d(false, &[], &[ABANDONED]),
        M15 | R3 | W9 | A12 => d(false, &[], &[UNPLAYABLE]),
        M16 => d(
            true,
            &[S::R],
            &[
                TRUST,
                LOST_CONTACT,
                LADDER,
                gave_up(Cause::CouldNotConnect(Stage::Mint)),
                MEDIA,
            ],
        ),

        R1 => d(false, &[S::W, S::A], &[]),
        R2 => d(false, &[S::M], &[]),
        R5 | R6 | R8 | R9 | R10 => d(true, &[], &[]),
        R14 => d(true, &[S::H, S::M], &[MEDIA, LADDER]),

        W1 => d(false, &[S::A], &[]),
        W2 | W11 | W12 | W13 | W14 | W15 | W16 => d(true, &[], &[]),
        W3 | W4 | W5 => d(false, &[S::M], &[]),
        W6 | A8 => d(false, &[S::H], &[NOT_ASSIGNED]),
        W10 | A3 => d(false, &[], &[PLAYING]),
        W17 => d(
            true,
            &[S::M],
            &[MEDIA, gave_up(Cause::CouldNotConnect(Stage::Signaling))],
        ),

        A1 | A2 | A16 | A17 | A18 => d(true, &[], &[]),
        A4 | A5 | A6 | A7 => d(false, &[S::M], &[]),
        A14 | A15 => d(true, &[S::M, S::R], &[]),
        A19 => d(
            true,
            &[],
            &[
                gave_up(Cause::CouldNotConnect(Stage::Signaling)),
                gave_up(Cause::CouldNotConnect(Stage::Decode)),
                gave_up(Cause::CouldNotConnect(Stage::Presentation)),
                MEDIA,
            ],
        ),

        C1 => d(true, &[], &[gave_up(Cause::StillRunning)]),
        C2 => d(true, &[], &[gave_up(Cause::ServerStalled)]),
        C3 | C4 => d(true, &[], &[]),
        C5 => d(
            true,
            &[],
            &[
                STILL_LIVE,
                gave_up(Cause::HostClosed(Read::Unknown)),
                gave_up(Cause::ReconnectRefused),
                gave_up(Cause::NoRecord),
                LOST_CONTACT,
            ],
        ),

        K1 => d(false, &[], &[RELEASED, CANCELLED]),
        K2 | K3 | K4 => d(true, &[], &[CANCELLED]),
        K5 | K7 | K8 => d(true, &[], &[]),
        K6 => d(
            false,
            &[],
            &[RELEASED, CANCELLED, gave_up(Cause::UnconfirmedGuess)],
        ),
        K9 => d(false, &[], &[(Outcome::UserCancel, Cause::SignIn, false)]),
        K10 => d(
            false,
            &[],
            &[(Outcome::UserCancel, Cause::UpdateRequired, false)],
        ),
        K11 => d(
            true,
            &[],
            &[(Outcome::UserCancel, Cause::CancelUnconfirmed, false)],
        ),
    }
}

fn by_id(id: &str) -> Rule {
    *Rule::EXPLICIT
        .iter()
        .find(|rule| rule.id() == id)
        .unwrap_or_else(|| panic!("no rule {id}"))
}

/// A declaration, in the words of the appendix's `Next` column.
fn in_the_appendixs_words(rule: Rule) -> BTreeSet<String> {
    let declared = declared(rule);
    let id = rule.id();
    let global = id.starts_with('X');
    let leaving = matches!(rule, Rule::X10 | Rule::X11);
    let mut out = BTreeSet::new();
    if declared.stay {
        out.insert(match (global, leaving) {
            // X10 and X11 stay only in K, which the column writes as K.
            (true, true) => "K".to_owned(),
            (true, false) => "same".to_owned(),
            (false, _) => id.split('.').next().expect("a prefix").to_owned(),
        });
    }
    out.extend(declared.go.iter().map(|s| s.name().to_owned()));
    for (outcome, _, _) in &declared.ends {
        out.insert(match outcome {
            Outcome::Playing => "Playing".to_owned(),
            // The global leave rules write a bare E for the player's own end.
            _ if leaving => "E".to_owned(),
            Outcome::Rejected => "E rejected".to_owned(),
            Outcome::GaveUp => "E gave up".to_owned(),
            Outcome::ServerEnd => "E server end".to_owned(),
            Outcome::TakenOver => "E taken over".to_owned(),
            Outcome::UserCancel | Outcome::Detached => "E user cancel".to_owned(),
        });
    }
    out
}

#[test]
fn the_declared_exits_are_the_appendixs_next_column() {
    let mut wrong = Vec::new();
    for row in appendix::rule_rows() {
        let (stated, here) = (
            appendix::next_targets(&row.next),
            in_the_appendixs_words(by_id(&row.id)),
        );
        if stated != here {
            wrong.push(format!(
                "{}: the appendix says {stated:?}, declared {here:?}",
                row.id
            ));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn every_declared_exit_is_observed_and_no_other() {
    let corpus = corpus();
    let mut observed: BTreeMap<Rule, HashSet<(To, bool)>> = BTreeMap::new();
    for &(rule, _, to, released) in &corpus.steps {
        observed.entry(rule).or_default().insert((to, released));
    }
    let mut wrong = Vec::new();
    let defaults = StateKind::ALL.iter().map(|&s| Rule::Default(s));
    for rule in Rule::EXPLICIT.iter().copied().chain(defaults) {
        let declared = declared(rule);
        let mut expected: HashSet<(To, bool)> = HashSet::new();
        if declared.stay {
            expected.insert((To::Stay, false));
        }
        expected.extend(declared.go.iter().map(|&s| (To::Go(s), false)));
        expected.extend(declared.ends.iter().map(|&(o, _, r)| (To::End(o), r)));
        let seen = observed.remove(&rule).unwrap_or_default();
        for miss in expected.difference(&seen) {
            wrong.push(format!("{}: declared {miss:?}, never observed", rule.id()));
        }
        for extra in seen.difference(&expected) {
            wrong.push(format!("{}: observed {extra:?}, not declared", rule.id()));
        }
    }
    // Every end, with its cause.
    let ends: HashSet<(Rule, End)> = corpus
        .ends
        .iter()
        .map(|e| (e.rule, (e.outcome, e.cause, e.released)))
        .collect();
    let declared_ends: HashSet<(Rule, End)> = Rule::EXPLICIT
        .iter()
        .flat_map(|&rule| declared(rule).ends.into_iter().map(move |end| (rule, end)))
        .collect();
    for (rule, end) in declared_ends.difference(&ends) {
        wrong.push(format!(
            "{}: declared end {end:?}, never observed",
            rule.id()
        ));
    }
    for (rule, end) in ends.difference(&declared_ends) {
        wrong.push(format!("{}: observed end {end:?}, not declared", rule.id()));
    }
    wrong.sort();
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn every_live_state_has_a_bounded_exit() {
    let bounds = appendix::tables(appendix::section("What bounds each state"));
    let stated: Vec<&str> = bounds[0].1.iter().map(|row| row[0].as_str()).collect();
    let live: Vec<StateKind> = StateKind::ALL
        .iter()
        .copied()
        .filter(|&s| s != StateKind::E)
        .collect();
    assert_eq!(stated, live.iter().map(|s| s.name()).collect::<Vec<_>>());
    for &state in &live {
        // A `Tick` rule…
        let tick = rule_for(state, EventKind::Tick);
        assert!(
            !matches!(tick, Rule::Default(_)),
            "{} has no Tick rule",
            state.name()
        );
        let declared = declared(tick);
        if state == StateKind::P0 {
            // …or the stated driver bound for P0: P0.6 does nothing, and the `POST` is one
            // request the driver limits.
            assert!(declared.stay && declared.go.is_empty() && declared.ends.is_empty());
            assert!(bounds[0].1[0][1].contains("30 s"));
            assert_eq!(POST_LIMIT_MS, 30_000);
            assert_eq!(Run::reach(state).launch.deadline(), None);
        } else {
            // …that can leave the state, and does by the state's deadline when nothing but
            // `Tick` arrives. (`left_alone_it_leaves` checked that from thousands of places.)
            assert!(
                !declared.go.is_empty() || !declared.ends.is_empty(),
                "{}'s Tick rule never leaves it",
                state.name()
            );
            let mut run = Run::reach(state);
            if state == StateKind::K {
                // With the `POST` in flight K waits on the driver's limit; then it reconciles.
                assert_eq!(run.launch.deadline(), None);
                run.ev(Event::LaunchUnknown);
            }
            let deadline = run.launch.deadline().expect("a deadline is armed");
            let waited = run.tick_until_moved(500, 2_000_000);
            assert_ne!(run.kind(), state, "{} never left", state.name());
            assert!(
                run.clock.awake_ms <= deadline + 500,
                "{} left after {waited} ms, past its deadline",
                state.name()
            );
        }
    }
    assert!(corpus().left_alone > 0);
}

/// The edges between live states the walks observed: (from, to) and the rules that make the move.
fn edges() -> BTreeMap<(StateKind, StateKind), BTreeSet<Rule>> {
    let mut out: BTreeMap<(StateKind, StateKind), BTreeSet<Rule>> = BTreeMap::new();
    for &(rule, from, to, _) in &corpus().steps {
        if let To::Go(to) = to {
            out.entry((from, to)).or_default().insert(rule);
        }
    }
    out
}

/// Which states reach which, over the edges a filter keeps.
fn reaches(
    edges: &BTreeMap<(StateKind, StateKind), BTreeSet<Rule>>,
    keep: impl Fn(Rule, StateKind, StateKind) -> bool,
) -> HashSet<(StateKind, StateKind)> {
    let mut closure: HashSet<(StateKind, StateKind)> = edges
        .iter()
        .filter(|((from, to), rules)| rules.iter().any(|&rule| keep(rule, *from, *to)))
        .map(|(&edge, _)| edge)
        .collect();
    loop {
        let more: Vec<(StateKind, StateKind)> = closure
            .iter()
            .flat_map(|&(a, b)| {
                closure
                    .iter()
                    .filter(move |&&(c, _)| c == b)
                    .map(move |&(_, d)| (a, d))
            })
            .filter(|pair| !closure.contains(pair))
            .collect();
        if more.is_empty() {
            return closure;
        }
        closure.extend(more);
    }
}

/// The states that lie on a cycle of the kept edges, grouped by the cycle they share.
fn cycles(
    edges: &BTreeMap<(StateKind, StateKind), BTreeSet<Rule>>,
    keep: impl Fn(Rule, StateKind, StateKind) -> bool,
) -> BTreeSet<BTreeSet<StateKind>> {
    let reach = reaches(edges, keep);
    StateKind::ALL
        .iter()
        .filter(|&&s| reach.contains(&(s, s)))
        .map(|&s| {
            StateKind::ALL
                .iter()
                .copied()
                .filter(|&t| reach.contains(&(s, t)) && reach.contains(&(t, s)))
                .collect()
        })
        .collect()
}

#[test]
fn no_cycle_is_free() {
    let edges = edges();
    let reach = reaches(&edges, |_, _, _| true);

    // The edges that lie on a cycle, and the rules that walk them, are the appendix's table.
    let cyclic: BTreeMap<(&str, &str), BTreeSet<&str>> = edges
        .iter()
        .filter(|((from, to), _)| reach.contains(&(*to, *from)))
        .map(|((from, to), rules)| {
            (
                (from.name(), to.name()),
                rules.iter().map(|rule| rule.id()).collect(),
            )
        })
        .collect();
    let table = appendix::cycle_edges();
    let stated: BTreeMap<(&str, &str), BTreeSet<&str>> = table
        .iter()
        .map(|edge| {
            (
                (edge.from.as_str(), edge.to.as_str()),
                edge.rules.iter().map(String::as_str).collect(),
            )
        })
        .collect();
    assert_eq!(cyclic, stated);
    assert_eq!(table.len(), stated.len(), "an edge listed twice");
    // "18 cycle edges, 0 unpaced."
    assert_eq!(
        appendix::mechanical_check()[8..],
        [cyclic.len() as u64, 0],
        "the appendix's mechanical check"
    );
    assert_eq!(cyclic.len(), 18);

    // Every such move has a cost, and it is of the kinds the table names for its edge.
    // (`Watch` checked on every step that the cost was really paid.)
    for edge in &table {
        let (from, to) = (state(&edge.from), state(&edge.to));
        assert!(on_a_cycle(from, to), "{} to {}", edge.from, edge.to);
        let kinds: BTreeSet<&str> = edge
            .rules
            .iter()
            .map(|id| match cost(by_id(id), from, to) {
                Some(Cost::Attach | Cost::NotAssigned | Cost::Prepaid) => "count",
                Some(Cost::Once) => "once",
                Some(Cost::Time) => "time",
                None => panic!("{id}: {} to {} costs nothing", edge.from, edge.to),
            })
            .collect();
        let stated: BTreeSet<&str> = edge
            .cost
            .split(';')
            .filter_map(|part| part.trim().split(':').next())
            .filter(|kind| ["count", "once", "time"].contains(kind))
            .collect();
        assert_eq!(kinds, stated, "{} to {}: {}", edge.from, edge.to, edge.cost);
    }
    for &from in StateKind::ALL {
        for &to in StateKind::ALL {
            let listed = stated.contains_key(&(from.name(), to.name()));
            assert_eq!(
                on_a_cycle(from, to),
                listed,
                "{} to {}",
                from.name(),
                to.name()
            );
        }
    }

    // Cycles paced only by time stay inside P0, P1, P2 (the admission deadline) or H, M, R (the
    // media deadline). Neither deadline is re-armed (`Watch`), and each group has a state whose
    // `Tick` checks its deadline on the way round.
    let timed =
        |rule: Rule, from: StateKind, to: StateKind| cost(rule, from, to) == Some(Cost::Time);
    let groups = BTreeSet::from([
        BTreeSet::from([StateKind::P0, StateKind::P1, StateKind::P2]),
        BTreeSet::from([StateKind::H, StateKind::M, StateKind::R]),
    ]);
    assert_eq!(cycles(&edges, timed), groups);
    // An attach counted at R.1 pays for the way out of W or A too: no cycle runs on time and
    // prepaid moves alone, so every lap through W or A crosses R.1 or a `4409`.
    let unspent = |rule: Rule, from: StateKind, to: StateKind| {
        matches!(cost(rule, from, to), Some(Cost::Time | Cost::Prepaid))
    };
    assert_eq!(cycles(&edges, unspent), groups);
    // With the counted and the once-only moves put back, the second group grows to every state
    // an attach can visit, and there is no third.
    let all = BTreeSet::from([
        BTreeSet::from([StateKind::P0, StateKind::P1, StateKind::P2]),
        BTreeSet::from([
            StateKind::H,
            StateKind::M,
            StateKind::R,
            StateKind::W,
            StateKind::A,
        ]),
    ]);
    assert_eq!(cycles(&edges, |_, _, _| true), all);
}

fn state(name: &str) -> StateKind {
    *StateKind::ALL
        .iter()
        .find(|s| s.name() == name)
        .unwrap_or_else(|| panic!("no state {name}"))
}

#[test]
fn every_terminal_outcome_names_what_is_shown_and_whether_it_releases() {
    use CardAction as B;
    // G5, row by row.
    let cards: Vec<(Cause, &[CardAction], Claim)> = vec![
        (Cause::UpdateRequired, &[B::Update], Claim::NoClaim),
        (Cause::SignIn, &[B::SignIn], Claim::NoClaim),
        (Cause::ServerEnd, &[B::TryAgain], Claim::Ended),
        (Cause::Gone, &[B::TryAgain], Claim::Ended),
        (
            Cause::LostContact,
            &[B::CheckAgain, B::Back],
            Claim::Unknown,
        ),
        (Cause::Trust, &[B::CheckAgain, B::Back], Claim::Unknown),
        (Cause::NoRecord, &[B::CheckAgain, B::Back], Claim::Unknown),
        (
            Cause::ServerStalled,
            &[B::KeepWaiting, B::EndSession],
            Claim::LiveAtLastRead,
        ),
        (
            Cause::Unplayable,
            &[B::EndSession, B::Back],
            Claim::LiveAtLastRead,
        ),
        (Cause::TakeoverRefused, &[B::Rejoin, B::Back], Claim::Live),
        (Cause::TakeoverAbandoned, &[B::Rejoin, B::Back], Claim::Live),
        (Cause::HostClosed(Read::Live), &[B::Rejoin], Claim::Live),
        (
            Cause::HostClosed(Read::Unknown),
            &[B::CheckAgain],
            Claim::Unknown,
        ),
        (Cause::ReconnectRefused, &[B::TryAgain], Claim::Ended),
        (
            Cause::StillRunning,
            &[B::Rejoin, B::EndSession],
            Claim::Live,
        ),
        (Cause::AccessRefused, &[B::Back], Claim::NoClaim),
        (
            Cause::Unconfirmed,
            &[B::CheckAgain, B::Back],
            Claim::Unknown,
        ),
        (Cause::NothingToCompare, &[B::Back], Claim::Unknown),
        (Cause::NotSent, &[B::TryAgain, B::Back], Claim::NoSession),
        (
            Cause::UnconfirmedGuess,
            &[B::EndSession, B::CheckAgain, B::Back],
            Claim::Unknown,
        ),
        (
            Cause::TakenOver,
            &[B::TakeBack, B::Leave],
            Claim::OnAnotherDevice,
        ),
    ];
    let mut named: HashSet<Cause> = HashSet::new();
    for (cause, actions, claim) in cards {
        assert_eq!(
            cause.visible(),
            Visible::Card { actions, claim },
            "{cause:?}"
        );
        named.insert(cause);
    }
    for &cause in Cause::ALL {
        match cause {
            Cause::CouldNotConnect(_) => assert_eq!(
                cause.visible(),
                Visible::Card {
                    actions: &[B::Rejoin, B::EndSession],
                    claim: Claim::LiveAtLastRead
                }
            ),
            Cause::Rejected => assert_eq!(cause.visible(), Visible::Toast),
            Cause::CancelUnconfirmed => assert_eq!(cause.visible(), Visible::Note),
            Cause::Playing | Cause::UserCancel | Cause::Detached => {
                assert_eq!(cause.visible(), Visible::Nothing)
            }
            other => assert!(named.contains(&other), "{other:?} has no row"),
        }
    }

    // Every end a rule declares: what it shows fits its outcome, and only the four rules of G1
    // release.
    let mut causes: HashSet<Cause> = HashSet::new();
    let mut releasing: BTreeSet<&str> = BTreeSet::new();
    for &rule in Rule::EXPLICIT {
        for (outcome, cause, release) in declared(rule).ends {
            causes.insert(cause);
            let shown = cause.visible();
            match outcome {
                Outcome::Playing | Outcome::Detached => assert_eq!(shown, Visible::Nothing),
                // The player's own end shows nothing, or what K could not do for it.
                Outcome::UserCancel => assert!(
                    matches!(
                        cause,
                        Cause::UserCancel
                            | Cause::CancelUnconfirmed
                            | Cause::SignIn
                            | Cause::UpdateRequired
                    ),
                    "{}: {cause:?}",
                    rule.id()
                ),
                Outcome::Rejected => assert_eq!(shown, Visible::Toast, "{}", rule.id()),
                Outcome::GaveUp | Outcome::ServerEnd | Outcome::TakenOver => assert!(
                    matches!(shown, Visible::Card { actions, .. } if !actions.is_empty()),
                    "{}: {cause:?} shows {shown:?}",
                    rule.id()
                ),
            }
            if release {
                assert_eq!((outcome, cause), (Outcome::UserCancel, Cause::UserCancel));
                releasing.insert(rule.id());
            }
            // A session that is followed is one a give-up left behind, unreleased.
            // K.9 and K.10 show the sign-in or the update on the player's own end: no session.
            let own_end = outcome == Outcome::UserCancel
                && matches!(cause, Cause::SignIn | Cause::UpdateRequired);
            assert!(!cause.followed() || own_end || (outcome == Outcome::GaveUp && !release));
        }
    }
    assert_eq!(releasing, BTreeSet::from(["K.1", "K.6", "X10", "X11"]));
    assert_eq!(
        causes,
        Cause::ALL.iter().copied().collect::<HashSet<_>>(),
        "a cause no rule ends with, or an end with a cause `Cause::ALL` lacks"
    );
}

#[test]
fn every_entry_to_c_or_e_stops_the_engine() {
    // `Watch` asserted on every step of every walk that `StopEngine` is emitted exactly on entry
    // to C, or to E other than Playing. Here: that every such entry was among those steps.
    let corpus = corpus();
    let entered = |to: To| -> BTreeSet<StateKind> {
        corpus
            .steps
            .iter()
            .filter(|step| step.2 == to)
            .map(|step| step.1)
            .collect()
    };
    assert_eq!(
        entered(To::Go(StateKind::C)),
        BTreeSet::from([
            StateKind::H,
            StateKind::M,
            StateKind::R,
            StateKind::W,
            StateKind::A
        ])
    );
    let ended: BTreeSet<StateKind> = corpus
        .steps
        .iter()
        .filter(|step| matches!(step.2, To::End(outcome) if outcome != Outcome::Playing))
        .map(|step| step.1)
        .collect();
    let live: BTreeSet<StateKind> = StateKind::ALL
        .iter()
        .copied()
        .filter(|&s| s != StateKind::E)
        .collect();
    assert_eq!(ended, live);

    // And by hand: once into C, not again from C into E, never for Playing.
    let stops = |list: &[Action]| list.iter().filter(|a| **a == Action::StopEngine).count();
    let mut run = Run::reach(StateKind::A);
    let epoch = run.launch.epoch();
    assert_eq!(stops(&run.send(EventKind::SessionClosed).list), 1);
    assert_eq!(
        run.launch.epoch(),
        epoch + 1,
        "stopping the engine closes the epoch"
    );
    let done = run.ev(Event::RecordEnded {
        record: record(RecordState::Stopped),
    });
    assert_eq!((done.rule, stops(&done.list)), (Rule::X5, 0));
    assert_eq!(run.count(|a| *a == Action::StopEngine), 1);
    let mut run = Run::reach(StateKind::A);
    assert_eq!(stops(&run.first_frame().list), 0);
    assert!(run.launch.is_playing());
    let mut run = Run::reach(StateKind::P0);
    let done = run.send(EventKind::Unauthorized);
    assert_eq!((done.rule, stops(&done.list)), (Rule::X4, 1));
}
