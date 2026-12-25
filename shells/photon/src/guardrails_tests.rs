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

/// Lexical backstop for `cfg`'d-out code (the Linux backend, mobile) that clippy on a Mac does
/// not compile; `clippy::disallowed_methods` (`clippy.toml`) is the primary guard.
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

/// Lexical backstop for `cfg`'d-out code (the Linux backend, mobile) that clippy on a Mac does
/// not compile; `clippy::disallowed_methods` (`clippy.toml`) is the primary guard.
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

const SILENCED: &[&str] = &[
    "disallowed_methods",
    "disallowed-methods",
    "clippy::disallowed_methods",
    "clippy::disallowed-methods",
    "clippy::style",
    "clippy::all",
    "warnings",
];

fn has_word(s: &str, w: &str) -> bool {
    !word(s.as_bytes(), w).is_empty()
}

fn ident_at(s: &str) -> &str {
    let s = s.trim_start();
    &s[..s.bytes().take_while(|&b| ident(b)).count()]
}

fn match_close(b: &[u8], open: usize, close: u8) -> usize {
    let (ch, mut d) = (b[open], 0usize);
    for (i, &c) in b[open..].iter().enumerate() {
        d = d + usize::from(c == ch) - usize::from(c == close);
        if d == 0 {
            return open + i;
        }
    }
    b.len().saturating_sub(1)
}

fn repo_files(root: &Path, dir: &Path, out: &mut Vec<String>) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for p in rd.flatten().map(|e| e.path()) {
        let n = p.file_name().and_then(|s| s.to_str()).unwrap_or("");
        if p.is_dir() && !matches!(n, "target" | "third_party" | "protocol" | ".git") {
            repo_files(root, &p, out);
        } else if p.is_file() {
            let rel = p.strip_prefix(root).unwrap().to_string_lossy();
            out.push(rel.replace('\\', "/"));
        }
    }
}

fn check_clippy_crate(
    primary: &[u8],
    dir: &str,
    toml: &str,
    cfg: Option<&[u8]>,
    dot: bool,
) -> Vec<String> {
    let text = String::from_utf8_lossy(primary);
    let mut errs = Vec::new();
    for p in ["gpui_ui_kit::Button::new", "gpui_ui_kit::Input::new"] {
        if !text.contains(&format!("\"{p}\"")) {
            errs.push(format!("missing {p}"));
        }
    }
    let mut in_deps = false;
    let uses = toml.lines().any(|r| {
        let l = r.split('#').next().unwrap_or("").trim();
        if l.starts_with('[') {
            in_deps = l.contains("dependencies") && !l.contains("workspace.dependencies");
        }
        in_deps && l.contains("gpui-ui-kit")
    });
    if uses && dot {
        errs.push(format!("{dir}/.clippy.toml"));
    }
    if uses && cfg != Some(primary) {
        errs.push(format!("{dir}/clippy.toml"));
    }
    errs
}

fn check_constructors(ty: &str, source: &str) -> Vec<String> {
    let mut code = code_only(source);
    blank_test_mods(&mut code);
    let text = String::from_utf8_lossy(&code);
    let (mut errs, mut ctors) = (Vec::new(), BTreeSet::new());
    for at in word(&code, "struct") {
        let a = text[..at].rsplit(['}', ';']).next().unwrap_or("");
        if ident_at(&text[at + 6..]) == ty && a.contains("derive") && has_word(a, "Default") {
            errs.push(format!("{ty} derives Default"));
        }
    }
    for at in word(&code, "impl") {
        if !matches!(before(&code, at).last(), None | Some(b'}' | b';' | b']')) {
            continue;
        }
        let Some(i) = text[at..].find('{').map(|n| at + n) else {
            continue;
        };
        let (hdr, body) = (&text[at + 4..i], &text[i + 1..match_close(&code, i, b'}')]);
        if let Some(f) = word(hdr.as_bytes(), "for").into_iter().next() {
            if ident_at(&hdr[f + 3..]) == ty {
                for b in ["Default", "From", "TryFrom"] {
                    if has_word(&hdr[..f], b) {
                        errs.push(format!("impl {b} for {ty}"));
                    }
                }
            }
            continue;
        }
        let h = hdr.trim_start();
        let h = if h.starts_with('<') {
            &h[match_close(h.as_bytes(), 0, b'>') + 1..]
        } else {
            h
        };
        if ident_at(h) != ty {
            continue;
        }
        let bb = body.as_bytes();
        for f in word(bb, "fn") {
            if !before(bb, f).ends_with(b"pub") {
                continue;
            }
            let Some(lp) = body[f + 2..].find('(').map(|n| f + 2 + n) else {
                continue;
            };
            let rp = match_close(bb, lp, b')');
            let p0 = body[lp + 1..rp].split(',').next().unwrap_or("");
            let tail = body[rp + 1..].split(['{', ';']).next().unwrap_or("");
            let ret = tail.split("where").next().unwrap_or("");
            if !has_word(p0, "self") && (has_word(ret, "Self") || has_word(ret, ty)) {
                ctors.insert(ident_at(&body[f + 2..]).to_owned());
            }
        }
    }
    if !ctors.remove("new") {
        errs.push(format!("{ty}::new missing"));
    }
    errs.extend(ctors.into_iter().map(|c| format!("{ty}::{c}")));
    errs
}

fn check_silenced_allows(source: &str, allow_kit: bool) -> (Vec<String>, usize) {
    let mut code = code_only(source);
    blank_test_mods(&mut code);
    let s: String = code
        .iter()
        .filter(|b| !b.is_ascii_whitespace())
        .map(|&b| b as char)
        .collect();
    let (b, mut errs, mut kit_ok) = (s.as_bytes(), Vec::new(), 0);
    for (i, _) in s.match_indices('#') {
        let (inner, open) = if s[i..].starts_with("#![") {
            (true, i + 2)
        } else if s[i..].starts_with("#[") {
            (false, i + 1)
        } else {
            continue;
        };
        let close = match_close(b, open, b']');
        let attr = &s[open + 1..close];
        let hit = ["allow(", "expect("].iter().any(|kw| {
            attr.match_indices(kw).any(|(at, _)| {
                let p = at + kw.len();
                let end = match_close(attr.as_bytes(), p - 1, b')');
                (at == 0 || !ident(attr.as_bytes()[at - 1]))
                    && attr[p..end].split(',').any(|l| SILENCED.contains(&l))
            })
        });
        if hit {
            let next = s[close + 1..].split([';', '{']).next().unwrap_or("");
            if allow_kit
                && !inner
                && attr == "allow(clippy::disallowed_methods)"
                && next.contains("Input::new")
            {
                kit_ok += 1;
            } else {
                errs.push(format!("#[{attr}]"));
            }
        }
    }
    (errs, kit_ok)
}

fn check_config_text(rel: &str, text: &str) -> Vec<String> {
    let mut errs = Vec::new();
    if text.contains("CLIPPY_CONF_DIR") {
        errs.push(format!("{rel}: CLIPPY_CONF_DIR"));
    }
    if rel == "Cargo.toml" || rel.ends_with("/Cargo.toml") {
        let bad = |k: &str| SILENCED.contains(&k) || matches!(k, "style" | "all");
        let mut sec = String::new();
        for raw in text.lines() {
            let l = raw.split('#').next().unwrap_or("").trim();
            if let Some(s) = l.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
                sec = s.trim().into();
            } else if sec.starts_with("lints") || sec.starts_with("workspace.lints") {
                if let Some((k, v)) = l.split_once('=') {
                    let k = k.trim().trim_matches(['"', '\'']);
                    let leaf = sec.split('.').next_back().is_some_and(bad);
                    if (v.contains("\"allow\"") || v.contains("'allow'"))
                        && (bad(k) || (k == "level" && leaf))
                    {
                        errs.push(format!("{rel}: [{sec}] {l}"));
                    }
                }
            }
        }
    }
    if rel.starts_with("scripts/")
        || rel.starts_with(".github/workflows/")
        || rel.starts_with(".cargo/")
        || rel.contains("/.cargo/")
    {
        let b = text.as_bytes();
        for flag in ["-A", "--allow"] {
            for (at, _) in text.match_indices(flag) {
                if at > 0 && (ident(b[at - 1]) || b[at - 1] == b'-') {
                    continue;
                }
                let tail = text[at + flag.len()..]
                    .trim_start_matches(|c: char| " \t\r\n=,\"'".contains(c));
                let tok = tail
                    .split(|c: char| !(c.is_ascii_alphanumeric() || "_-:".contains(c)))
                    .next()
                    .unwrap_or("");
                if SILENCED.contains(&tok) {
                    errs.push(format!("{rel}: {flag} {tok}"));
                }
            }
        }
    }
    errs
}

#[test]
fn clippy_config_bans_raw_toolkit_constructors() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let primary = std::fs::read(root.join("shells/photon/clippy.toml")).unwrap();
    let (mut all, mut errs, mut seen) = (Vec::new(), Vec::new(), BTreeSet::new());
    repo_files(&root, &root, &mut all);
    for r in all
        .into_iter()
        .filter(|f| f == "Cargo.toml" || f.ends_with("/Cargo.toml"))
    {
        let d = Path::new(&r).parent().unwrap_or(Path::new(""));
        let dir = d.to_string_lossy().replace('\\', "/");
        seen.insert(dir.clone());
        let toml = std::fs::read_to_string(root.join(&r)).unwrap();
        let cfg = std::fs::read(root.join(d).join("clippy.toml")).ok();
        let dot = root.join(d).join(".clippy.toml").exists();
        errs.extend(check_clippy_crate(
            &primary,
            &dir,
            &toml,
            cfg.as_deref(),
            dot,
        ));
    }
    assert!(seen.contains("shells/photon") && seen.contains("shells/photon-web"));
    assert_eq!(errs, Vec::<String>::new());
    let ok = br#""gpui_ui_kit::Button::new" "gpui_ui_kit::Input::new""#;
    let dep = "[dependencies]\ngpui-ui-kit=\"0.1\"";
    let tdep = "[target.'cfg(target_family=\"wasm\")'.dependencies]\ngpui-ui-kit=\"0.1\"";
    assert!(check_clippy_crate(ok, "a", dep, Some(ok), false).is_empty());
    assert!(check_clippy_crate(ok, "b", "[dependencies]\nserde=\"1\"", None, false).is_empty());
    assert!(!check_clippy_crate(ok, "c", tdep, None, false).is_empty());
    assert!(!check_clippy_crate(ok, "a", dep, Some(ok), true).is_empty());
    assert!(!check_clippy_crate(b"", "a", dep, Some(ok), false).is_empty());
}

#[test]
fn toolkit_constructor_list_matches_vendored_source() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../third_party/gpui_ui_kit/src");
    let lib = std::fs::read_to_string(dir.join("lib.rs")).unwrap();
    assert!(
        lib.contains("pub use button::")
            && lib.contains("Button")
            && lib.contains("pub use input::")
            && lib.contains("Input")
    );
    for (ty, f) in [("Button", "button.rs"), ("Input", "input.rs")] {
        let errs = check_constructors(ty, &std::fs::read_to_string(dir.join(f)).unwrap());
        assert!(errs.is_empty(), "{f}: {errs:?}");
    }
    let base = "pub struct Button; impl Button { pub fn new()->Self{Self}";
    assert!(check_constructors(
        "Button",
        &format!("{base} pub fn x(mut self)->Self{{self}} pub fn h()->u8{{0}} }}")
    )
    .is_empty());
    for bad in [
        format!("{base} pub fn icon()->Self{{Self}} }}"),
        "pub struct Button; impl Button { pub fn icon()->Button{Button} }".into(),
        format!("{base} }} impl Default for Button {{}}"),
        format!("{base} }} impl From<u8> for Button {{}}"),
        format!("{base} }} impl TryFrom<u8> for Button {{}}"),
        format!("#[derive(Default)] {base} }}"),
    ] {
        assert!(!check_constructors("Button", &bad).is_empty(), "{bad}");
    }
}

#[test]
fn disallowed_methods_is_never_silenced() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let (mut errs, mut kit_ok) = (Vec::new(), 0);
    for dir in [
        "shells/photon/src",
        "shells/photon-web/src",
        "shells/photon/apple-mobile/src",
    ] {
        let (base, mut files) = (root.join(dir), Vec::new());
        rs_files(&base, &base, &mut files);
        assert!(!files.is_empty(), "empty: {dir}");
        for rel in files {
            let src = std::fs::read_to_string(base.join(&rel)).unwrap();
            let (fe, ok) =
                check_silenced_allows(&src, dir == "shells/photon/src" && rel == "kit.rs");
            kit_ok += ok;
            errs.extend(fe.into_iter().map(|e| format!("{dir}/{rel}: {e}")));
        }
    }
    assert_eq!((errs, kit_ok), (vec![], 1));
    let ok = "#[allow(clippy::too_many_arguments)]\nfn f(){ #[allow(clippy::disallowed_methods)] let i = Input::new(id); // #[allow(warnings)]\n}";
    assert_eq!(check_silenced_allows(ok, true), (vec![], 1));
    assert!(!check_silenced_allows(ok, false).0.is_empty());
    for bad in [
        "#![allow(clippy::disallowed_methods)]",
        "# ! [ expect ( warnings ) ]",
        "#[cfg_attr(all(), allow(clippy::style))] fn f(){}",
        "#[expect(clippy::all)] fn f(){}",
        "#[allow(clippy::disallowed_methods, dead_code)] let i = Input::new(id);",
        "#[allow(clippy::disallowed_methods)] fn f(){ let i = Input::new(id); }",
    ] {
        assert!(!check_silenced_allows(bad, true).0.is_empty(), "{bad}");
    }
}

#[test]
fn clippy_lint_is_not_disabled_by_config() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let (mut errs, mut all) = (Vec::new(), Vec::new());
    repo_files(&root, &root, &mut all);
    for rel in all {
        let check = rel == "Cargo.toml"
            || rel.ends_with("/Cargo.toml")
            || rel.starts_with("scripts/")
            || rel.starts_with(".github/")
            || rel.starts_with(".cargo/")
            || rel.contains("/.cargo/");
        if let Ok(Some(t)) = check
            .then(|| std::fs::read_to_string(root.join(&rel)))
            .transpose()
        {
            errs.extend(check_config_text(&rel, &t));
        }
    }
    assert_eq!(errs, Vec::<String>::new());
    assert!(check_config_text("Cargo.toml", "[lints.clippy]\nall=\"warn\"").is_empty());
    assert!(check_config_text("scripts/a.sh", "ls -A \"$D\"").is_empty());
    assert!(check_config_text(
        ".cargo/config.toml",
        "rustflags=[\"-C\",\"link-args=-ObjC\"]"
    )
    .is_empty());
    for (p, bad) in [
        ("scripts/a.sh", "CLIPPY_CONF_DIR=/tmp cargo clippy"),
        ("Cargo.toml", "[lints.clippy]\ndisallowed_methods=\"allow\""),
        (
            "Cargo.toml",
            "[lints.clippy]\ndisallowed-methods={level=\"allow\"}",
        ),
        ("Cargo.toml", "[workspace.lints.clippy]\nstyle=\"allow\""),
        (
            "scripts/a.sh",
            "cargo clippy -- -A clippy::disallowed_methods",
        ),
        (
            ".github/workflows/ci.yml",
            "cargo clippy -- -Aclippy::style",
        ),
        ("scripts/a.sh", "cargo clippy -- --allow=clippy::all"),
        (".cargo/config.toml", "rustflags=[\"-A\",\"warnings\"]"),
    ] {
        assert!(!check_config_text(p, bad).is_empty(), "{p}: {bad}");
    }
}
