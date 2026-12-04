//! Reduced motion (design language §3.1, delta 12): no scale, no travel, no glint; cross-fades
//! capped at `dur-micro`. gpui draws every `with_animation` still when `App::reduce_motion` is set
//! (a one-shot at its end, a repeating one at its first frame), so an opacity animation obeys the
//! setting on its own: it becomes an instant change, within the cap. An animation that moves or
//! scales something must also say what it draws at rest, so its function reads the setting
//! (`theme::motion_reduced()` or `cx.reduce_motion()`).
//!
//! The test scans the view code for every animation site and names the function it is in. Each
//! must be on [`AUDITED`]; every entry there must still animate; and a site whose animator moves
//! or scales (`.left(`, `.top(`, `.w(`, `.scale`, …) must be in a function that reads the
//! setting. Comments, string literals and a file's `#[cfg(test)] mod` are ignored, as in
//! `beam_readers_tests.rs`, whose scanner this shares.

use std::collections::BTreeSet;
use std::path::Path;

use super::beam_readers_tests::{code_only, functions, tests_start};

/// What an audited site does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Motion {
    /// Opacity only: still under reduced motion (gpui), an instant change at most.
    Fade,
    /// Moves or scales: its function draws it at rest under reduced motion.
    Travel,
}

/// Every animation in the views, as audited for delta 12.
const AUDITED: &[(&str, &str, Motion)] = &[
    // The art skeleton's pulse (Home's rail and hero, a library tile): opacity, a repeating
    // animation gpui draws at its first frame.
    ("home_view.rs", "skeleton", Motion::Fade),
    ("library_view.rs", "cover", Motion::Fade),
    // The palette's entrance (owner review 2026-11-25): `dur-palette` fade and an 8-point
    // settle; drawn at rest under reduced motion.
    ("library_view.rs", "arriving", Motion::Travel),
    // The loader's glint: travels along the active segment; at rest under reduced motion.
    ("loader_view.rs", "track", Motion::Travel),
    // The art-to-video handoff: `dur-fade` opacity, drawn at its end at once.
    ("loader_view.rs", "handoff", Motion::Fade),
    // The strip's glass over a scrolled page: `dur-micro` opacity.
    ("screens.rs", "bar", Motion::Fade),
    // The capture hint's arrival: `dur-fade` opacity, drawn at its end at once.
    ("screens.rs", "release_hint", Motion::Fade),
];

const SCANNED: &[&str] = &[
    "screens.rs",
    "home_view.rs",
    "library_view.rs",
    "game_view.rs",
    "loader_view.rs",
    "hud_view.rs",
    "play_view.rs",
    "view.rs",
    "elements.rs",
];

/// What makes an animation: gpui's, a spring, or a frame callback driving a value.
const SITES: &[&str] = &[
    "with_animation(",
    "Animation::new(",
    "spring(",
    "request_animation_frame(",
];

/// Calls in an animator that move or scale what it draws.
const TRAVEL: &[&str] = &[
    ".left(",
    ".right(",
    ".top(",
    ".bottom(",
    ".m(",
    ".mx(",
    ".my(",
    ".mt(",
    ".mb(",
    ".ml(",
    ".mr(",
    ".w(",
    ".h(",
    ".size(",
    "scale",
    "translate",
    "rotate",
];

/// What reads the setting.
const GATES: &[&str] = &["motion_reduced()", "reduce_motion()"];

/// `code[open..]` up to the parenthesis that closes the one at `open`.
fn call(code: &[u8], open: usize) -> &[u8] {
    let mut depth = 0;
    for (at, &c) in code.iter().enumerate().skip(open) {
        match c {
            b'(' => depth += 1,
            b')' => {
                depth -= 1;
                if depth == 0 {
                    return &code[open..=at];
                }
            }
            _ => {}
        }
    }
    &code[open..]
}

fn contains(haystack: &[u8], needle: &str) -> bool {
    haystack
        .windows(needle.len())
        .any(|window| window == needle.as_bytes())
}

/// One animation site: its file, function, whether its animator moves or scales, and whether
/// its function reads the setting.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Site {
    file: String,
    function: String,
    travels: bool,
    gated: bool,
}

fn sites_in(src: &Path, files: &[&str]) -> Vec<Site> {
    let mut sites = Vec::new();
    for file in files {
        let source = std::fs::read_to_string(src.join(file)).expect("source");
        let mut code = code_only(&source);
        code.truncate(tests_start(&code));
        let fns = functions(&code);
        for needle in SITES {
            let bytes = needle.as_bytes();
            for at in 0..code.len().saturating_sub(bytes.len() - 1) {
                if &code[at..at + bytes.len()] != bytes
                    || (at > 0 && (code[at - 1].is_ascii_alphanumeric() || code[at - 1] == b'_'))
                {
                    continue;
                }
                let index = fns.iter().rposition(|(start, _)| *start < at);
                let (start, function) =
                    index.map_or((0, "<module>".to_owned()), |i| fns[i].clone());
                let end = index
                    .and_then(|i| fns.get(i + 1))
                    .map_or(code.len(), |(next, _)| *next);
                let body = &code[start..end];
                let animator = call(&code, at + bytes.len() - 1);
                sites.push(Site {
                    file: file.to_string(),
                    function,
                    travels: TRAVEL.iter().any(|t| contains(animator, t)),
                    gated: GATES.iter().any(|g| contains(body, g)),
                });
            }
        }
    }
    sites.sort();
    sites.dedup();
    sites
}

#[test]
fn every_animation_obeys_reduced_motion() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let sites = sites_in(&src, SCANNED);
    let found: BTreeSet<(String, String)> = sites
        .iter()
        .map(|site| (site.file.clone(), site.function.clone()))
        .collect();
    let audited: BTreeSet<(String, String)> = AUDITED
        .iter()
        .map(|(file, function, _)| (file.to_string(), function.to_string()))
        .collect();
    let unaudited: Vec<_> = found.difference(&audited).collect();
    assert!(
        unaudited.is_empty(),
        "an animation not audited for reduced motion (add it to AUDITED once it obeys §3.1): \
         {unaudited:?}"
    );
    let stale: Vec<_> = audited.difference(&found).collect();
    assert!(
        stale.is_empty(),
        "audited but no longer animating: {stale:?}"
    );
    for site in &sites {
        let (_, _, motion) = AUDITED
            .iter()
            .find(|(file, function, _)| *file == site.file && *function == site.function)
            .expect("audited");
        if site.travels {
            assert_eq!(
                *motion,
                Motion::Travel,
                "{}::{} moves or scales: audit it as Travel",
                site.file,
                site.function
            );
        }
        if *motion == Motion::Travel {
            assert!(
                site.gated,
                "{}::{} moves or scales but never reads reduced motion",
                site.file, site.function
            );
        }
    }
}

#[test]
fn the_motion_scanner_tells_fades_from_travel() {
    let dir = std::env::temp_dir().join(format!("motion-audit-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("temp dir");
    let sample = r#"
fn fade() { div().with_animation("a", Animation::new(d), |d, t| d.opacity(t)) }
fn slide() {
    div().with_animation(
        "b",
        Animation::new(d).repeat(),
        |d, t| d.left(relative(t)),
    )
}
fn held() {
    if theme::motion_reduced() { return; }
    div().with_animation("c", Animation::new(d), |d, t| d.w(px(t)))
}
fn quiet() {
    // div().with_animation("d", Animation::new(d), |d, t| d.left(t))
    let s = "with_animation(";
}
"#;
    std::fs::write(dir.join("sample.rs"), sample).expect("write");
    let sites = sites_in(&dir, &["sample.rs"]);
    let summary: Vec<(&str, bool, bool)> = sites
        .iter()
        .filter(|site| site.travels || site.function != "quiet")
        .map(|site| (site.function.as_str(), site.travels, site.gated))
        .collect();
    // Each function has two sites (`with_animation(`, `Animation::new(`); the latter's call is
    // only the duration, so it never travels.
    assert!(summary.contains(&("fade", false, false)));
    assert!(summary.contains(&("slide", true, false)));
    assert!(summary.contains(&("held", true, true)));
    assert!(!sites.iter().any(|site| site.function == "quiet"));
    let _ = std::fs::remove_dir_all(&dir);
}
