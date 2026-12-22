//! Kit guardrails (#13): the source of the views is scanned so that a button's look cannot drift
//! back out of the kit (`kit.rs`) and the registry (`design/semantics.json`).
//!
//! - **Role** (core's `ui::Role`) is not constructible in a view: only `kit.rs` names it, plus the
//!   automation element export, which reports it.
//! - **Danger colour** (`DANGER`, `DANGER_TEXT`, `DANGER_BG`, `DANGER_LINE`) is read by the kit and
//!   by the few functions on [`DANGER_READERS`] (status tones, alerts, error text: none a button
//!   for an action). A destructive action's button is drawn through `kit::action_button`.
//! - **Colour literals** (`rgb(`, `rgba(`, `hsla(`, `gpui::red()`, `Rgba { .. }`, ...) live only
//!   in [`COLOUR_FILES`]; everything else takes a token.
//! - **Action labels**: the registry's words ("End session", "Try again", ...) are not Rust string
//!   literals in the views; they come from `ActionId::spec().label()`.
//!
//! Comments, string literals (except for the label lint, which reads them), a file's
//! `#[cfg(test)] mod` and test-only files are ignored. Every allow-list is checked for stale
//! entries too. A scanner is shared with `beam_readers_tests`.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use quasar_client_core::ui::{ActionId, Role};

use super::beam_readers_tests::{code_only, functions};

/// (file, function) pairs that name core's `ui::Role` outside the kit.
const ROLE_READERS: &[(&str, &str)] = &[
    // Reports the role a drawn kit control has, as text, in the automation element list.
    ("automation/driver.rs", "state"),
];

/// (file, function) pairs that read a danger token (or `kit::NoticeTone::Danger` /
/// `kit::notice_palette`) outside the kit. None draws a registry action's button.
const DANGER_READERS: &[(&str, &str)] = &[
    // Token plumbing: the theme's status colours (error text, badge and alert fills).
    ("theme.rs", "kit_theme"),
    // The account page's status tones (error text in a row / live-region status, not a button).
    ("account_view.rs", "notice_tone"),
    ("account_view.rs", "tone_color"),
    // Launch-option verdict tones (dot, text) and the option notice: text, not a button.
    ("game_view.rs", "tone_color"),
    ("game_view.rs", "launch_options"),
    // The favourite heart on the game page: a toggle glyph, not a destructive action.
    ("game_view.rs", "hero"),
    // The HUD's alert stripe and signal bars: status tones.
    ("hud_view.rs", "alerts"),
    ("hud_view.rs", "signal"),
    // The toast's danger variant: an alert card, its close is a neutral ×.
    ("loader_view.rs", "toast"),
    // The sign-in / form error box (`problem`): error text on a card.
    ("screens.rs", "problem"),
];

/// Files that may build a colour value from numbers rather than take a token.
const COLOUR_FILES: &[&str] = &[
    // Turns a token's 0xRRGGBB (and alpha) into GPUI's colour: the one place tokens become colours.
    "theme.rs",
    // The glass edge's border colour (a white, alpha-weighted line).
    "glass.rs",
    // The native tint's colour.
    "platform/tint.rs",
];

/// (file, function) pairs allowed to hold a registry label as a string literal.
const LABEL_LITERALS: &[(&str, &str)] = &[
    // The game page's own failed-catalogue and missing-game buttons (`GAME_RETRY`, `GAME_MISSING`):
    // drawn through `kit::button`, but they are not the launch card's actions, which the registry
    // names. A registry action of their own would put the words there.
    ("game_view.rs", "placeholder"),
    // The same two buttons as automation elements.
    ("elements.rs", "game_elements"),
    // The confirm dialogs' titles; their confirm buttons read the registry (`LabelContext::Confirm`).
    ("model/account.rs", "dialog"),
    // A sentence ("Password change failed. Try again."), not a button.
    ("model/account_ui.rs", "password_words"),
];

type Pair = (String, String);
/// What a finder reports: the offset in the file and what was found there.
type Found = Vec<(usize, String)>;

fn pairs(list: &[(&str, &str)]) -> BTreeSet<Pair> {
    list.iter()
        .map(|(f, n)| (f.to_string(), n.to_string()))
        .collect()
}

#[derive(Debug, PartialEq, Eq, PartialOrd, Ord, Clone)]
struct Hit {
    file: String,
    function: String,
    line: usize,
    what: String,
}

fn ident(c: u8) -> bool {
    c.is_ascii_alphanumeric() || c == b'_'
}

/// Every non-test `.rs` file under `dir`, relative to `root`, `/`-separated.
fn rs_files(root: &Path, dir: &Path, out: &mut Vec<String>) {
    let mut entries: Vec<PathBuf> = std::fs::read_dir(dir)
        .expect("src dir")
        .map(|e| e.expect("entry").path())
        .collect();
    entries.sort();
    for path in entries {
        if path.is_dir() {
            rs_files(root, &path, out);
            continue;
        }
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
        let test_file = name == "tests.rs" || name.ends_with("_tests.rs");
        if name.ends_with(".rs") && !test_file {
            let rel = path.strip_prefix(root).expect("under src");
            out.push(rel.to_string_lossy().replace('\\', "/"));
        }
    }
}

/// Blanks every `#[cfg(test)] mod` (its attributes, name and whole `{ .. }` body, or up to the `;`
/// of `mod name;`) wherever it is in the file, line structure kept.
fn blank_test_mods(code: &mut [u8]) {
    let text = String::from_utf8_lossy(code).into_owned();
    let mut from = 0;
    while let Some(at) = text[from..].find("#[cfg(test)]") {
        let start = from + at;
        from = start + 1;
        let mut rest = start + "#[cfg(test)]".len();
        loop {
            let tail = text[rest..].trim_start();
            rest = text.len() - tail.len();
            if !tail.starts_with("#[") {
                break;
            }
            rest += tail.find(']').map_or(tail.len(), |n| n + 1);
        }
        let tail = &text[rest..];
        if !(tail.starts_with("mod ") || tail.starts_with("pub mod ")) {
            continue;
        }
        let bytes = text.as_bytes();
        let mut end = rest;
        while end < bytes.len() && bytes[end] != b'{' && bytes[end] != b';' {
            end += 1;
        }
        if end < bytes.len() && bytes[end] == b'{' {
            let mut depth = 0usize;
            while end < bytes.len() {
                match bytes[end] {
                    b'{' => depth += 1,
                    b'}' => {
                        depth -= 1;
                        if depth == 0 {
                            break;
                        }
                    }
                    _ => {}
                }
                end += 1;
            }
        }
        let end = (end + 1).min(code.len());
        for byte in &mut code[start..end] {
            if *byte != b'\n' {
                *byte = b' ';
            }
        }
    }
}

/// `finder(source, code)` gives (offset, what) per hit in a file's non-test code; this names the
/// file, function and line.
fn scan(src: &Path, finder: &dyn Fn(&str, &[u8]) -> Found) -> BTreeSet<Hit> {
    let mut files = Vec::new();
    rs_files(src, src, &mut files);
    // Never a vacuous scan: the whole tree, the kit and the nested modules among it.
    assert!(
        files.len() > 50,
        "the scan found only {} files",
        files.len()
    );
    for must in ["kit.rs", "model/account.rs", "automation/driver.rs"] {
        assert!(
            files.iter().any(|file| file == must),
            "the scan did not visit {must}"
        );
    }
    let mut hits = BTreeSet::new();
    for file in files {
        let source = std::fs::read_to_string(src.join(&file)).expect("source");
        let mut code = code_only(&source);
        blank_test_mods(&mut code);
        let fns = functions(&code);
        for (at, what) in finder(&source, &code) {
            let function = fns
                .iter()
                .rev()
                .find(|(start, _)| *start < at)
                .map_or("<module>".to_owned(), |(_, name)| name.clone());
            let line = 1 + source.as_bytes()[..at]
                .iter()
                .filter(|&&c| c == b'\n')
                .count();
            hits.insert(Hit {
                file: file.clone(),
                function,
                line,
                what,
            });
        }
    }
    hits
}

/// Offsets of `name` as a whole identifier.
fn word(code: &[u8], name: &str) -> Vec<usize> {
    let n = name.as_bytes();
    let mut found = Vec::new();
    let mut at = 0;
    while at + n.len() <= code.len() {
        if &code[at..at + n.len()] == n
            && (at == 0 || !ident(code[at - 1]))
            && code.get(at + n.len()).is_none_or(|&c| !ident(c))
        {
            found.push(at);
        }
        at += 1;
    }
    found
}

/// The first non-whitespace byte at or after `at`.
fn next_byte(code: &[u8], at: usize) -> u8 {
    code[at.min(code.len())..]
        .iter()
        .copied()
        .find(|c| !c.is_ascii_whitespace())
        .unwrap_or(0)
}

/// The text just before `at`, whitespace skipped.
fn before(code: &[u8], at: usize) -> &[u8] {
    let mut end = at;
    while end > 0 && code[end - 1].is_ascii_whitespace() {
        end -= 1;
    }
    &code[..end]
}

fn role_uses(_: &str, code: &[u8]) -> Vec<(usize, String)> {
    word(code, "Role")
        .into_iter()
        // GPUI's own accessibility `gpui::Role` is the view's to use.
        .filter(|&at| !before(code, at).ends_with(b"gpui::"))
        .map(|at| (at, "core's ui::Role".to_owned()))
        .collect()
}

/// Every danger token the design tokens define (`D_DANGER` is the danger dot's).
const DANGER_TOKENS: &[&str] = &[
    "DANGER",
    "DANGER_TEXT",
    "DANGER_BG",
    "DANGER_LINE",
    "D_DANGER",
];

fn danger_reads(_: &str, code: &[u8]) -> Vec<(usize, String)> {
    let mut found: Vec<(usize, String)> = DANGER_TOKENS
        .iter()
        .flat_map(|name| {
            word(code, name)
                .into_iter()
                .map(move |at| (at, name.to_string()))
        })
        .collect();
    // `kit::notice_palette` hands out raw danger colour tokens when passed `NoticeTone::Danger`;
    // scan both so views cannot obtain a danger colour via the kit palette outside DANGER_READERS.
    // A file that names `NoticeTone` can also reach the variant through an import
    // (`use kit::NoticeTone::{self, Danger}`, `use NoticeTone::*`) or an alias
    // (`use kit::NoticeTone as T; T::Danger`), so in such a file a bare `Danger` or one behind
    // an alias path counts too. Other enums' `X::Danger` (`SignalTone`, `ToastVariant`) do not.
    if !word(code, "NoticeTone").is_empty() {
        let mut paths = vec![b"NoticeTone::".to_vec()];
        let text = String::from_utf8_lossy(code);
        let mut rest = text.as_ref();
        while let Some(i) = rest.find("NoticeTone as ") {
            rest = &rest[i + "NoticeTone as ".len()..];
            let alias: String = rest
                .chars()
                .take_while(|c| c.is_alphanumeric() || *c == '_')
                .collect();
            if !alias.is_empty() {
                paths.push(format!("{alias}::").into_bytes());
            }
        }
        for at in word(code, "Danger") {
            let head = before(code, at);
            let aliased = paths.iter().any(|p| head.ends_with(p));
            if aliased || !head.ends_with(b"::") {
                found.push((at, "NoticeTone::Danger".to_owned()));
            }
        }
    }
    for at in word(code, "notice_palette") {
        found.push((at, "notice_palette".to_owned()));
    }
    found.sort_by_key(|(at, _)| *at);
    found
}

const COLOUR_CALLS: &[&str] = &[
    "rgb",
    "rgba",
    "hsl",
    "hsla",
    "red",
    "white",
    "black",
    "blue",
    "green",
    "yellow",
    "transparent_black",
    "transparent_white",
    "opaque_grey",
];

fn colour_literals(_: &str, code: &[u8]) -> Vec<(usize, String)> {
    let mut found = Vec::new();
    for name in COLOUR_CALLS {
        for at in word(code, name) {
            let preceded_by_dot = before(code, at).ends_with(b".");
            let after = at + name.len();
            let is_fn_def = before(code, at).ends_with(b"fn");
            if next_byte(code, after) == b'(' && !preceded_by_dot && !is_fn_def {
                found.push((at, format!("{name}(..)")));
            }
        }
    }
    for name in ["Rgba", "Hsla"] {
        for at in word(code, name) {
            let after = at + name.len();
            let head = before(code, at);
            // A struct literal, not a return type (`-> Rgba {`) or an impl header.
            let type_position = head.ends_with(b"->")
                || head.ends_with(b"for")
                || head.ends_with(b"impl")
                || head.ends_with(b"struct")
                || head.ends_with(b"gpui::") && before(code, at - 6).ends_with(b"->");
            if next_byte(code, after) == b'{' && !type_position {
                found.push((at, format!("{name} {{ .. }}")));
            }
        }
    }
    found
}

/// The label fragments the registry fixes:
/// - multi-word labels (or the fixed prefix before `{this}`) matched anywhere inside a string literal;
/// - one-word labels of destructive actions ("Revoke", "Remove", "End", "Ending…", "Revoking…")
///   matched as exact string literals so views cannot hard-code a destructive button label.
fn registry_labels() -> (BTreeSet<String>, BTreeSet<String>) {
    let mut phrases = BTreeSet::new();
    let mut destructive_words = BTreeSet::new();
    for &id in ActionId::ALL {
        let destructive = id.spec().role() == Role::Destructive;
        for label in id.spec().labels() {
            let fixed = label.split("{this}").next().unwrap_or(label).trim();
            if fixed.split_whitespace().count() > 1 {
                phrases.insert(fixed.to_owned());
            } else if destructive && !fixed.is_empty() {
                destructive_words.insert(fixed.to_owned());
            }
        }
    }
    (phrases, destructive_words)
}

fn label_literals<'a>(
    phrases: &'a BTreeSet<String>,
    destructive_words: &'a BTreeSet<String>,
) -> impl Fn(&str, &[u8]) -> Vec<(usize, String)> + 'a {
    move |source, code| {
        let mut found = Vec::new();
        let mut i = 0;
        while i < code.len() {
            if code[i] != b'"' {
                i += 1;
                continue;
            }
            let Some(len) = code[i + 1..].iter().position(|&c| c == b'"') else {
                break;
            };
            let literal = &source[i + 1..i + 1 + len];
            for label in phrases {
                if literal.contains(label.as_str()) {
                    found.push((i, label.clone()));
                }
            }
            let trimmed = literal.trim();
            if destructive_words.contains(trimmed) {
                found.push((i, trimmed.to_owned()));
            }
            i += len + 2;
        }
        found
    }
}

fn raw_toolkit_button(_: &str, code: &[u8]) -> Vec<(usize, String)> {
    let mut found = Vec::new();
    for at in word(code, "Button") {
        let after = at + "Button".len();
        if code[after..].starts_with(b"::new(") {
            found.push((at, "Button::new(..)".to_owned()));
        }
    }
    found
}

/// (file, function) pairs that construct a platform game-input `Input::new(..)` rather than
/// `gpui_ui_kit::Input`.
const GAME_INPUT_HOSTS: &[(&str, &str)] = &[("app.rs", "new"), ("linux_app.rs", "new")];

fn raw_toolkit_input(_: &str, code: &[u8]) -> Vec<(usize, String)> {
    let mut found = Vec::new();
    for at in word(code, "Input") {
        let after = at + "Input".len();
        if code[after..].starts_with(b"::new(") {
            found.push((at, "Input::new(..)".to_owned()));
        }
    }
    found
}

fn src() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("src")
}

fn in_functions(hits: &BTreeSet<Hit>, allowed: &BTreeSet<Pair>, rule: &str, fix: &str) {
    let strays: Vec<String> = hits
        .iter()
        .filter(|h| !allowed.contains(&(h.file.clone(), h.function.clone())))
        .map(|h| format!("  {}:{} in fn {}: {}", h.file, h.line, h.function, h.what))
        .collect();
    assert!(strays.is_empty(), "{rule}:\n{}\n{fix}", strays.join("\n"));
    let seen: BTreeSet<Pair> = hits
        .iter()
        .map(|h| (h.file.clone(), h.function.clone()))
        .collect();
    let stale: Vec<_> = allowed.difference(&seen).collect();
    assert!(
        stale.is_empty(),
        "allow-listed but no longer hit: {stale:?}"
    );
}

#[test]
fn views_do_not_construct_a_role() {
    let hits = scan(&src(), &role_uses);
    let hits = hits.into_iter().filter(|h| h.file != "kit.rs").collect();
    in_functions(
        &hits,
        &pairs(ROLE_READERS),
        "core's ui::Role is named outside the kit",
        "A button's role comes from its registry action: draw it through the kit \
         (`kit::action_button(ActionId::..)`), never pick a role in a view.",
    );
}

#[test]
fn danger_colour_is_read_only_by_the_kit_and_status_tones() {
    let hits = scan(&src(), &danger_reads);
    let hits = hits.into_iter().filter(|h| h.file != "kit.rs").collect();
    in_functions(
        &hits,
        &pairs(DANGER_READERS),
        "a danger colour token is read outside the kit",
        "A destructive action is red because its registry role says so: draw it through the kit \
         (`kit::action_button`). A status tone or error text may be added to DANGER_READERS \
         with its reason.",
    );
}

#[test]
fn colour_literals_live_only_where_tokens_become_colours() {
    let hits = scan(&src(), &colour_literals);
    let allowed: BTreeSet<&str> = COLOUR_FILES.iter().copied().collect();
    let strays: Vec<String> = hits
        .iter()
        .filter(|h| !allowed.contains(h.file.as_str()))
        .map(|h| format!("  {}:{} in fn {}: {}", h.file, h.line, h.function, h.what))
        .collect();
    assert!(
        strays.is_empty(),
        "a colour literal outside the colour files:\n{}\nTake a token from `design::tokens` \
         (and draw a button through the kit) instead of a literal.",
        strays.join("\n")
    );
    let seen: BTreeSet<&str> = hits.iter().map(|h| h.file.as_str()).collect();
    let stale: Vec<_> = allowed.difference(&seen).collect();
    assert!(stale.is_empty(), "allow-listed but no literal: {stale:?}");
}

#[test]
fn registry_labels_are_not_string_literals_in_the_views() {
    let (phrases, destructive_words) = registry_labels();
    for must in [
        "End session",
        "Sign out",
        "Try again",
        "Launch again",
        "Back to game",
    ] {
        assert!(
            phrases.contains(must),
            "the registry no longer has {must:?}"
        );
    }
    for must in ["Revoke", "Remove", "End"] {
        assert!(
            destructive_words.contains(must),
            "the registry no longer checks destructive one-word label {must:?}"
        );
    }
    let hits = scan(&src(), &label_literals(&phrases, &destructive_words));
    in_functions(
        &hits,
        &pairs(LABEL_LITERALS),
        "a registry action's label is written as a string literal",
        "A button's words come from the registry: draw it through the kit \
         (`kit::action_button(ActionId::..)`, `ActionId::spec().label()`).",
    );
}

#[test]
fn views_do_not_construct_raw_toolkit_buttons() {
    let hits = scan(&src(), &raw_toolkit_button);
    in_functions(
        &hits,
        &BTreeSet::new(),
        "a view constructs a raw gpui_ui_kit::Button",
        "Draw buttons through `kit::action_button`, `kit::button`, or `kit::dismiss_button` so \
         colours and action roles cannot bypass the action kit.",
    );
}

#[test]
fn views_do_not_construct_raw_toolkit_inputs() {
    let hits = scan(&src(), &raw_toolkit_input);
    let hits = hits.into_iter().filter(|h| h.file != "kit.rs").collect();
    in_functions(
        &hits,
        &pairs(GAME_INPUT_HOSTS),
        "a view constructs a raw gpui_ui_kit::Input",
        "Draw single-line text fields through `kit::field` so tokens, focus, key contexts and \
         accessibility stay in one place.",
    );
}

/// `NoticeTone::Danger` is caught however a view imports or aliases it, and another enum's
/// `Danger` variant is not.
#[test]
fn danger_scanner_sees_imported_and_aliased_notice_tone() {
    let sample = r##"
use kit::NoticeTone::{self, Danger};
use kit::NoticeTone as T;
fn view() {
    let a = Danger;
    let b = T::Danger;
    let c = SignalTone::Danger;
    let d = ToastVariant::Danger;
}
"##;
    let code = code_only(sample);
    let found: Vec<String> = danger_reads(sample, &code)
        .into_iter()
        .map(|(_, w)| w)
        .collect();
    assert_eq!(found, ["NoticeTone::Danger"; 3]);
    let other = "fn v() { let c = SignalTone::Danger; let d = Danger; }";
    assert!(danger_reads(other, &code_only(other)).is_empty());
}

/// The scanners find what they should in a sample, and skip comments, strings, `gpui::Role`,
/// types and test modules.
#[test]
fn the_scanners_find_violations_however_they_are_written() {
    let sample = r##"
fn view() {
    let a = Role::Destructive;
    let b = quasar_client_core::ui::Role::Neutral;
    let c = gpui::Role::Button;
    let d = tokens::DANGER_TEXT;
    let e = tokens::D_DANGER;
    let d2 = kit::NoticeTone::Danger;
    let d3 = kit::notice_palette(d2);
    let f = rgb(0x112233);
    let g = gpui::Rgba { r: 0.0, g: 0.0, b: 0.0, a: 1.0 };
    let h = "End session";
    let i = "Revoke";
    let j = gpui_ui_kit::Button::new("x", "Close");
    let k = gpui_ui_kit::Input::new("y");
    // Role::X DANGER NoticeTone::Danger notice_palette rgb(1) "End session" "Revoke" Button::new("x", "y") Input::new("y")
}
fn typed() -> gpui::Rgba { x }
#[cfg(test)]
mod tests { fn t() { let _ = Role::X; rgb(1); let _ = Button::new("a", "b"); let _ = Input::new("a"); } }
"##;
    let mut code = code_only(sample);
    blank_test_mods(&mut code);
    let names = |found: Vec<(usize, String)>| found.into_iter().map(|(_, w)| w).collect::<Vec<_>>();
    assert_eq!(role_uses(sample, &code).len(), 2);
    assert_eq!(
        names(danger_reads(sample, &code)),
        [
            "DANGER_TEXT",
            "D_DANGER",
            "NoticeTone::Danger",
            "notice_palette",
        ]
    );
    assert_eq!(
        names(colour_literals(sample, &code)),
        ["rgb(..)", "Rgba { .. }"]
    );
    let phrases: BTreeSet<String> = ["End session".to_owned()].into();
    let words: BTreeSet<String> = ["Revoke".to_owned()].into();
    assert_eq!(
        names(label_literals(&phrases, &words)(sample, &code)),
        ["End session", "Revoke"]
    );
    assert_eq!(
        names(raw_toolkit_button(sample, &code)),
        ["Button::new(..)"]
    );
    assert_eq!(names(raw_toolkit_input(sample, &code)), ["Input::new(..)"]);
}
