//! The matrix test: every state by event pair resolves to exactly one rule, and that rule is the
//! one the appendix's grid names. A pair that is missing, or that two rules match, fails with the
//! pair named.

use std::collections::{BTreeMap, BTreeSet};

use super::appendix::{self, Grid};
use super::*;

/// Every way a grid and a pair of selectors disagree, one line each, the pair named.
fn faults(
    grid: &Grid,
    global: impl Fn(StateKind, EventKind) -> Option<Rule>,
    state: impl Fn(StateKind, EventKind) -> Option<Rule>,
) -> Vec<String> {
    let mut out = Vec::new();
    let letters: Vec<&str> = StateKind::ALL.iter().map(|s| s.name()).collect();
    if grid.states != letters {
        out.push(format!(
            "the grid's columns are {:?}, the code's states are {letters:?}",
            grid.states
        ));
        return out;
    }
    for (name, _) in &grid.rows {
        if EventKind::ALL.iter().all(|e| e.name() != name) {
            out.push(format!("({name}): an event the code does not have"));
        }
    }
    for &event in EventKind::ALL {
        let rows: Vec<&Vec<String>> = grid
            .rows
            .iter()
            .filter(|(name, _)| name == event.name())
            .map(|(_, row)| row)
            .collect();
        if rows.len() > 1 {
            out.push(format!(
                "({}): {} rows in the grid",
                event.name(),
                rows.len()
            ));
        }
        for (column, &kind) in StateKind::ALL.iter().enumerate() {
            let pair = format!("({}, {})", kind.name(), event.name());
            let (by_global, by_state) = (global(kind, event), state(kind, event));
            if let (Some(a), Some(b)) = (by_global, by_state) {
                out.push(format!(
                    "{pair}: matched twice, by {} and {}",
                    a.id(),
                    b.id()
                ));
            }
            let code = by_global.or(by_state).map_or("·", Rule::id);
            match rows.first().and_then(|row| row.get(column)) {
                None => out.push(format!("{pair}: missing from the grid")),
                Some(cell) if cell != code => out.push(format!(
                    "{pair}: the grid says {cell}, the code says {code}"
                )),
                Some(_) => {}
            }
        }
    }
    out
}

#[test]
fn every_pair_resolves_to_exactly_the_rule_the_grid_names() {
    let grid = appendix::grid();
    let found = faults(&grid, global_rule, state_rule);
    assert!(found.is_empty(), "{}", found.join("\n"));

    let pairs = StateKind::ALL.len() * EventKind::ALL.len();
    let explicit = StateKind::ALL
        .iter()
        .flat_map(|&s| EventKind::ALL.iter().map(move |&e| rule_for(s, e)))
        .filter(|rule| !matches!(rule, Rule::Default(_)))
        .count();
    let globals = Rule::EXPLICIT
        .iter()
        .filter(|r| r.id().starts_with('X'))
        .count();
    assert_eq!(
        (StateKind::ALL.len(), EventKind::ALL.len(), pairs),
        (11, 47, 517)
    );
    assert_eq!((explicit, pairs - explicit), (208, 309));
    assert_eq!((globals, Rule::EXPLICIT.len() - globals), (13, 106));
    // The appendix states the same numbers: 11 by 47 is 517; explicit and default; 0 double;
    // global and state rules. (Its cycle-edge numbers are checked in `structure`.)
    let stated = appendix::mechanical_check();
    assert_eq!(
        stated[..8],
        [
            11,
            47,
            pairs as u64,
            explicit as u64,
            (pairs - explicit) as u64,
            0,
            globals as u64,
            (Rule::EXPLICIT.len() - globals) as u64
        ],
        "the appendix's mechanical check"
    );
}

#[test]
fn step_applies_the_rule_the_grid_names_for_every_pair() {
    let grid = appendix::grid();
    let mut wrong = Vec::new();
    let (mut pairs, mut fenced) = (0, 0);
    for (column, &kind) in StateKind::ALL.iter().enumerate() {
        let at = Run::reach(kind);
        for &event in EventKind::ALL {
            let mut run = at.clone();
            let sample = run.sample(event);
            // Q6: a launch with no session yet has asked for no read and no mint, so an answer
            // about a session is not its own and never reaches the pair's cell. The grid gives
            // such a pair no rule of its own, and `step` applies X1.
            let foreign =
                kind != StateKind::E && at.launch.id().is_none() && about(&sample).is_some();
            let applied = run.ev(sample);
            let (_, row) = grid
                .rows
                .iter()
                .find(|(name, _)| name == event.name())
                .expect("the event's row");
            pairs += 1;
            let expected = if foreign {
                fenced += 1;
                Rule::X1
            } else {
                rule_for(kind, event)
            };
            if rule_for(kind, event).id() != row[column]
                || (foreign && row[column] != "·")
                || applied.rule != expected
                || applied.from != kind
            {
                wrong.push(format!(
                    "({}, {}): step applied {}, the grid says {}",
                    kind.name(),
                    event.name(),
                    applied.rule.id(),
                    row[column]
                ));
            }
        }
    }
    // P0, P1, P2 and K, by the eleven events that are about a session.
    assert_eq!(fenced, 44);
    assert_eq!(pairs, 517);
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn a_missing_pair_fails_with_the_pair_named() {
    let text = appendix::section("Grid");
    // A row gone from the document.
    let without: String = text
        .lines()
        .filter(|line| !line.starts_with("| `RecordRunning` |"))
        .collect::<Vec<_>>()
        .join("\n");
    let found = faults(&appendix::grid_of(&without), global_rule, state_rule);
    assert_eq!(found.len(), 11, "{found:?}");
    assert!(found.contains(&"(H, RecordRunning): missing from the grid".to_owned()));
    // A cell that names another rule.
    let moved = text.replace(
        "| `RecordRunning` | · | · | · | H.2 |",
        "| `RecordRunning` | · | · | · | H.3 |",
    );
    assert_ne!(moved, text);
    assert_eq!(
        faults(&appendix::grid_of(&moved), global_rule, state_rule),
        ["(H, RecordRunning): the grid says H.3, the code says H.2"]
    );
    // A rule the code lost: the pair falls to the default and the grid still names it.
    let lost = |s, e| state_rule(s, e).filter(|&rule| rule != Rule::W12);
    assert_eq!(
        faults(&appendix::grid(), global_rule, lost),
        ["(W, Decoded): the grid says W.12, the code says ·"]
    );
    // A column short.
    let short = text.replace("| K.11 | · |", "| K.11 |");
    assert_eq!(
        faults(&appendix::grid_of(&short), global_rule, state_rule),
        ["(E, Tick): missing from the grid"]
    );
}

#[test]
fn a_pair_matched_twice_fails_with_the_pair_named() {
    // A state rule that claims a pair a global rule already has.
    let doubled = |s, e| match (s, e) {
        (StateKind::H, EventKind::RecordEnded) => Some(Rule::H2),
        _ => state_rule(s, e),
    };
    assert_eq!(
        faults(&appendix::grid(), global_rule, doubled),
        ["(H, RecordEnded): matched twice, by X5 and H.2"]
    );
    // The real selectors never both answer.
    for &s in StateKind::ALL {
        for &e in EventKind::ALL {
            assert!(
                global_rule(s, e).is_none() || state_rule(s, e).is_none(),
                "({}, {})",
                s.name(),
                e.name()
            );
        }
    }
}

/// The states an `In` cell of the global rules names.
fn states_in(cell: &str) -> BTreeSet<&'static str> {
    let live = StateKind::ALL.iter().filter(|&&s| s != StateKind::E);
    match cell {
        "every live state" => live.map(|s| s.name()).collect(),
        "live except K" => live
            .filter(|&&s| s != StateKind::K)
            .map(|s| s.name())
            .collect(),
        list => list
            .split(',')
            .map(|name| {
                let name = name.trim();
                StateKind::ALL
                    .iter()
                    .find(|s| s.name() == name)
                    .unwrap_or_else(|| panic!("an `In` cell names {name:?}"))
                    .name()
            })
            .collect(),
    }
}

#[test]
fn the_rule_tables_and_the_grid_name_the_same_rules() {
    let rows = appendix::rule_rows();
    let listed: Vec<&str> = rows.iter().map(|row| row.id.as_str()).collect();
    let coded: Vec<&str> = Rule::EXPLICIT.iter().map(|rule| rule.id()).collect();
    assert_eq!(listed, coded, "rule tables against `Rule::EXPLICIT`");
    assert_eq!(listed.iter().collect::<BTreeSet<_>>().len(), 119);

    // Where each rule sits in the grid: its events and its states.
    let grid = appendix::grid();
    let mut placed: BTreeMap<&str, (BTreeSet<&str>, BTreeSet<&str>)> = BTreeMap::new();
    for (event, row) in &grid.rows {
        for (column, cell) in row.iter().enumerate() {
            if cell != "·" {
                let (events, states) = placed.entry(cell.as_str()).or_default();
                events.insert(event.as_str());
                states.insert(StateKind::ALL[column].name());
            }
        }
    }
    assert_eq!(
        placed.keys().copied().collect::<BTreeSet<_>>(),
        coded.iter().copied().collect::<BTreeSet<_>>(),
        "every rule is in the grid and the grid names no other"
    );
    for row in &rows {
        let (events, states) = &placed[row.id.as_str()];
        assert_eq!(
            events.iter().copied().collect::<Vec<_>>(),
            [row.event.as_str()],
            "{}: one event, the one its row names",
            row.id
        );
        let expected = match &row.states {
            // A global rule is in every state its `In` cell names.
            Some(cell) => states_in(cell),
            // A state rule is in its own column: the id's prefix.
            None => BTreeSet::from([row.id.split('.').next().expect("a state rule's prefix")]),
        };
        assert_eq!(states, &expected, "{}: its states", row.id);
    }
}

#[test]
fn the_constants_are_the_appendixs() {
    let s = |ms: Ms| ms / 1_000;
    let expected: Vec<(&str, Vec<u64>)> = vec![
        (
            "assigned ceiling, no served bound",
            vec![s(ASSIGNED_CEILING_MS)],
        ),
        (
            "margin over a served clock",
            vec![s(SERVED_CLOCK_MARGIN_MS)],
        ),
        ("no-record ceiling", vec![s(NO_RECORD_CEILING_MS)]),
        (
            "silence guard",
            vec![u64::from(SILENCE_GUARD_REQUESTS), s(SILENCE_GUARD_MS)],
        ),
        (
            "request limit before the first frame",
            vec![s(REQUEST_LIMIT_MS)],
        ),
        ("token usable", vec![s(TOKEN_USABLE_MS)]),
        ("media deadline", vec![s(MEDIA_DEADLINE_MS)]),
        ("mint wait", vec![s(MINT_WAIT_MS)]),
        (
            "transport mint before fallback",
            vec![s(TRANSPORT_MINT_FALLBACK_MS)],
        ),
        ("WebTransport connect", vec![s(WEBTRANSPORT_CONNECT_MS)]),
        ("no offer after socket open (W)", vec![s(NO_OFFER_MS)]),
        ("4409 closes", vec![u64::from(NOT_ASSIGNED_CLOSES)]),
        (
            "reconcile window",
            vec![
                s(RECONCILE_WINDOW_MS),
                u64::from(RECONCILE_LISTS),
                s(CLOSING_RECONCILE_CAP_MS),
            ],
        ),
        ("replacement wait", vec![s(REPLACEMENT_WAIT_MS)]),
        (
            "discontinuity",
            vec![
                s(DISCONTINUITY_GAP_MS),
                s(DISCONTINUITY_WALL_STEP_MS),
                s(WAKE_FLOOR_MS),
                s(WAKE_PUSH_CAP_MS),
            ],
        ),
    ];
    let stated: Vec<(String, Vec<u64>)> = appendix::constants()
        .into_iter()
        .map(|(name, value)| (name, appendix::numbers(&value)))
        .collect();
    let stated: Vec<(&str, Vec<u64>)> = stated
        .iter()
        .map(|(name, numbers)| (name.as_str(), numbers.clone()))
        .collect();
    assert_eq!(stated, expected);
    // The ones the rules state.
    assert_eq!(
        [
            ADMISSION_MS,
            ADMISSION_GRACE_CAP_MS,
            RUNG_SIGNALING_MS,
            RUNG_DECODE_MS,
            RUNG_PRESENTATION_MS,
            VIDEO_HOLD_MS,
            BACKOFF_BASE_MS,
            BACKOFF_MAX_MS,
            RETRY_AFTER_CAP_MS,
            CONFIRM_MS,
            LIST_EVERY_MS,
            POST_LIMIT_MS,
        ],
        [
            150_000, 600_000, 30_000, 20_000, 5_000, 60_000, 500, 8_000, 60_000, 2_000, 2_000,
            30_000
        ]
    );
    assert_eq!(
        (ATTACHES, REFUSAL_RETRIES, CONFIRM_READS, REPOSTS),
        (5, 5, 4, 1)
    );
    assert_eq!(
        (1..=6).map(backoff_ms).collect::<Vec<_>>(),
        [500, 1_000, 2_000, 4_000, 8_000, 8_000]
    );
}
