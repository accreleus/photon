//! The appendix, read as data: its grid, its rule tables, its cycle edges and its constants.
//! The tests compare the code with these, so the document and `step` cannot drift apart.

use std::collections::BTreeSet;

/// `docs/adr/0007-appendix-transition-matrix.md`, the specification.
pub(super) const TEXT: &str =
    include_str!("../../../../docs/adr/0007-appendix-transition-matrix.md");

/// The text of one `## ` section.
pub(super) fn section(title: &str) -> &'static str {
    let heading = format!("\n## {title}\n");
    let start = TEXT
        .find(&heading)
        .unwrap_or_else(|| panic!("the appendix has no section {title:?}"))
        + heading.len();
    let end = TEXT[start..]
        .find("\n## ")
        .map_or(TEXT.len(), |i| start + i);
    &TEXT[start..end]
}

/// The cells of one table line, without their backticks.
fn cells(line: &str) -> Vec<String> {
    let inner = line.trim().trim_start_matches('|').trim_end_matches('|');
    inner
        .split('|')
        .map(|cell| cell.trim().to_owned())
        .collect()
}

fn bare(cell: &str) -> String {
    cell.replace('`', "")
}

/// Every table of a text: its header, then its rows.
pub(super) fn tables(text: &str) -> Vec<(Vec<String>, Vec<Vec<String>>)> {
    let mut out: Vec<(Vec<String>, Vec<Vec<String>>)> = Vec::new();
    let mut open = false;
    for line in text.lines() {
        if !line.trim_start().starts_with('|') {
            open = false;
            continue;
        }
        let row = cells(line);
        if row
            .iter()
            .all(|c| !c.is_empty() && c.chars().all(|ch| ch == '-'))
        {
            continue;
        }
        if open {
            out.last_mut().expect("an open table").1.push(row);
        } else {
            out.push((row, Vec::new()));
            open = true;
        }
    }
    out
}

/// The grid: its state columns, and one row of cells per event.
pub(super) struct Grid {
    pub states: Vec<String>,
    pub rows: Vec<(String, Vec<String>)>,
}

pub(super) fn grid_of(text: &str) -> Grid {
    let found = tables(text);
    let (header, rows) = found.first().expect("the grid table");
    assert_eq!(header[0], "Event", "the grid's first column");
    Grid {
        states: header[1..].to_vec(),
        rows: rows
            .iter()
            .map(|row| (bare(&row[0]), row[1..].to_vec()))
            .collect(),
    }
}

pub(super) fn grid() -> Grid {
    grid_of(section("Grid"))
}

/// One row of a rule table.
#[derive(Debug, Clone)]
pub(super) struct RuleRow {
    pub id: String,
    pub event: String,
    /// The `In` column of a global rule.
    pub states: Option<String>,
    pub next: String,
}

/// The global rules, then the state rules, in the appendix's order.
pub(super) fn rule_rows() -> Vec<RuleRow> {
    let mut out = Vec::new();
    for (header, rows) in tables(section("Global rules")) {
        assert_eq!(header, ["Rule", "Event", "In", "Next", "Action"]);
        out.extend(rows.into_iter().map(|row| RuleRow {
            id: row[0].clone(),
            event: bare(&row[1]),
            states: Some(row[2].clone()),
            next: row[3].clone(),
        }));
    }
    for (header, rows) in tables(section("State rules")) {
        assert_eq!(header, ["Rule", "Event", "Next", "Action"]);
        out.extend(rows.into_iter().map(|row| RuleRow {
            id: row[0].clone(),
            event: bare(&row[1]),
            states: None,
            next: row[2].clone(),
        }));
    }
    out
}

/// The targets a `Next` cell names: state letters, `E <kind>`, `Playing`, `same`.
pub(super) fn next_targets(next: &str) -> BTreeSet<String> {
    next.replace(';', ",")
        .replace(" or ", ",")
        .split(',')
        .map(|item| {
            let item = item.trim();
            // "R to H" names a move for one state: its target.
            item.rsplit(" to ").next().unwrap_or(item).trim().to_owned()
        })
        .filter(|item| !item.is_empty())
        .collect()
}

/// One row of the cycle-edge table: from, to, the rules, what a lap costs.
#[derive(Debug, Clone)]
pub(super) struct CycleEdge {
    pub from: String,
    pub to: String,
    pub rules: BTreeSet<String>,
    pub cost: String,
}

pub(super) fn cycle_edges() -> Vec<CycleEdge> {
    let found = tables(section("Cycle edges"));
    let (header, rows) = found.first().expect("the cycle-edge table");
    assert_eq!(header, &["Edge", "Rules", "What a lap costs"]);
    rows.iter()
        .map(|row| {
            let (from, to) = row[0].split_once(" to ").expect("an edge is `X to Y`");
            CycleEdge {
                from: from.to_owned(),
                to: to.to_owned(),
                rules: row[1].split(',').map(|r| r.trim().to_owned()).collect(),
                cost: row[2].clone(),
            }
        })
        .collect()
}

/// The constants table: name and value cells.
pub(super) fn constants() -> Vec<(String, String)> {
    let found = tables(section("Constants"));
    let (header, rows) = found.first().expect("the constants table");
    assert_eq!(&header[..2], &["Constant", "Value"]);
    rows.iter()
        .map(|row| (bare(&row[0]), row[1].clone()))
        .collect()
}

/// The numbers a text states, in order: `10 s and 3 lists` is `[10, 3]`.
pub(super) fn numbers(text: &str) -> Vec<u64> {
    text.split(|c: char| !c.is_ascii_digit())
        .filter(|part| !part.is_empty())
        .map(|part| part.parse().expect("digits"))
        .collect()
}

/// The numbers of the mechanical check's first bullet: states, events, pairs, explicit, default,
/// double, global rules, state rules, cycle edges, unpaced.
pub(super) fn mechanical_check() -> Vec<u64> {
    let text = section("Mechanical check");
    let start = text.find("\n- ").expect("the check's first bullet") + 1;
    let end = text[start + 1..]
        .find("\n- ")
        .map_or(text.len(), |i| start + 1 + i);
    numbers(&text[start..end])
}
