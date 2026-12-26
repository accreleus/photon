//! Who may read the beam (design language §1.1): only the components that draw its forms, and
//! the token code that makes it. The test scans the source of the views, the element list, the
//! snapshot renderer and `design.rs`, finds every read of the beam, and names the function it
//! is in; each must be on [`READERS`], and every entry there must still read it.
//!
//! A read is a call of `beam(` (bare, `design::beam(`, `ui.beam()`, core's `accent.beam(..)`),
//! `beam_ring(`, `beam_underline(` or `Beam::new(`, or a `BEAM_*` token, with any whitespace or
//! line breaks inside the call. Comments and string literals are ignored, and so is a file's
//! `#[cfg(test)] mod`. A function is found by its `fn` keyword whatever precedes it (`pub(in
//! crate::x)`, `const`, `async`, `unsafe`, `extern "C"`).

use std::collections::BTreeSet;
use std::path::Path;

/// (file, function) pairs allowed to read the beam: the ring (`screens::ring`,
/// `library_view::ringed_on`, which `ringed` and the palette's active row draw through), the lit
/// destination's underline (`screens::strip_item`), the HUD's edge (`hud_view::beam_edge`), the
/// loader's track (`loader_view::track`), the launch-options panel's selected row
/// (`game_view::beam_lead`), `Ui::beam` (which makes the beam for them), and `design::beam` /
/// `design::beam_width` (the tokens), and `design::ring_reach` and `design::ring_line_reach` (how
/// far the ring and its line reach, the room a scroll container keeps for them; they draw nothing).
const READERS: &[(&str, &str)] = &[
    ("screens.rs", "beam"),
    ("screens.rs", "ring_shown"),
    ("screens.rs", "strip_item"),
    ("library_view.rs", "ringed_on"),
    ("hud_view.rs", "beam_edge"),
    ("loader_view.rs", "track"),
    ("game_view.rs", "beam_lead"),
    ("design.rs", "beam"),
    ("design.rs", "beam_width"),
    ("design.rs", "ring_reach"),
    ("design.rs", "ring_line_reach"),
];

const SCANNED: &[&str] = &[
    "account_view.rs",
    "screens.rs",
    "home_view.rs",
    "library_view.rs",
    "game_view.rs",
    "loader_view.rs",
    "hud_view.rs",
    "keyboard_view.rs",
    "view.rs",
    "elements.rs",
    "snapshot.rs",
    "design.rs",
];

const NEEDLES: &[&str] = &[
    "beam(",
    "beam_ring(",
    "beam_underline(",
    "Beam::new(",
    "BEAM_",
];

fn ident(c: u8) -> bool {
    c.is_ascii_alphanumeric() || c == b'_'
}

/// `source` with comments and the insides of string and char literals blanked to spaces (the
/// length and line structure kept).
pub(super) fn code_only(source: &str) -> Vec<u8> {
    let s = source.as_bytes();
    let mut out = s.to_vec();
    let mut i = 0;
    let blank = |out: &mut Vec<u8>, from: usize, to: usize| {
        for byte in &mut out[from..to] {
            if *byte != b'\n' {
                *byte = b' ';
            }
        }
    };
    while i < s.len() {
        if s[i..].starts_with(b"//") {
            let end = s[i..]
                .iter()
                .position(|&c| c == b'\n')
                .map_or(s.len(), |n| i + n);
            blank(&mut out, i, end);
            i = end;
        } else if s[i..].starts_with(b"/*") {
            let end = s[i + 2..]
                .windows(2)
                .position(|w| w == b"*/")
                .map_or(s.len(), |n| i + 2 + n + 2);
            blank(&mut out, i, end);
            i = end;
        } else if (i == 0 || !ident(s[i - 1]))
            && (s[i] == b'r' || (matches!(s[i], b'b' | b'c') && s.get(i + 1) == Some(&b'r')))
        {
            let r = i + usize::from(s[i] != b'r');
            let hashes = s[r + 1..].iter().take_while(|&&c| c == b'#').count();
            let q = r + 1 + hashes;
            if s.get(q) == Some(&b'"') {
                let mut j = q + 1;
                while j < s.len()
                    && !(s[j] == b'"'
                        && j + 1 + hashes <= s.len()
                        && s[j + 1..j + 1 + hashes].iter().all(|&c| c == b'#'))
                {
                    j += 1;
                }
                blank(&mut out, q + 1, j.min(s.len()));
                i = (j + 1 + hashes).min(s.len());
            } else {
                i += 1;
            }
        } else if s[i] == b'"' {
            let mut j = i + 1;
            while j < s.len() && s[j] != b'"' {
                j += if s[j] == b'\\' { 2 } else { 1 };
            }
            blank(&mut out, i + 1, j.min(s.len()));
            i = j + 1;
        } else if s[i] == b'\'' && i + 2 < s.len() && (s[i + 2] == b'\'' || s[i + 1] == b'\\') {
            // A char literal ('x' or '\n'), not a lifetime.
            let end = s[i + 1..]
                .iter()
                .position(|&c| c == b'\'')
                .map_or(s.len(), |n| i + 1 + n);
            blank(&mut out, i + 1, end);
            i = end + 1;
        } else {
            i += 1;
        }
    }
    out
}

/// Where a file's `#[cfg(test)]` module starts (an attribute followed, past other attributes,
/// by `mod`), else its end.
pub(super) fn tests_start(code: &[u8]) -> usize {
    let text = String::from_utf8_lossy(code);
    let mut from = 0;
    while let Some(at) = text[from..].find("#[cfg(test)]") {
        let start = from + at;
        let mut rest = text[start + "#[cfg(test)]".len()..].trim_start();
        while rest.starts_with("#[") {
            rest = rest[rest.find(']').map_or(rest.len(), |n| n + 1)..].trim_start();
        }
        if rest.starts_with("mod ") || rest.starts_with("pub mod ") {
            return start;
        }
        from = start + 1;
    }
    code.len()
}

/// Every `fn <name>` in `code`, by the offset of its keyword.
pub(super) fn functions(code: &[u8]) -> Vec<(usize, String)> {
    let mut found = Vec::new();
    let mut i = 0;
    while let Some(at) = code[i..].windows(2).position(|w| w == b"fn") {
        let at = i + at;
        i = at + 2;
        let before_ok = at == 0 || !ident(code[at - 1]);
        let after = code.get(at + 2).copied().unwrap_or(b' ');
        if !before_ok || !after.is_ascii_whitespace() {
            continue;
        }
        let name: String = code[at + 2..]
            .iter()
            .skip_while(|c| c.is_ascii_whitespace())
            .take_while(|&&c| ident(c))
            .map(|&c| c as char)
            .collect();
        if !name.is_empty() {
            found.push((at, name));
        }
    }
    found
}

/// The offsets (in `code`) of every beam read, whitespace inside a call ignored.
fn reads(code: &[u8]) -> Vec<usize> {
    // Squeeze whitespace out, keeping where each kept byte came from.
    let (squeezed, origin): (Vec<u8>, Vec<usize>) = code
        .iter()
        .enumerate()
        .filter(|(_, c)| !c.is_ascii_whitespace())
        .map(|(at, &c)| (c, at))
        .unzip();
    let mut found = Vec::new();
    for needle in NEEDLES {
        let needle = needle.as_bytes();
        for at in 0..squeezed.len().saturating_sub(needle.len() - 1) {
            if &squeezed[at..at + needle.len()] != needle {
                continue;
            }
            // Not the tail of a longer name (`lightbeam(`), nor a definition (`fnbeam(` once
            // the whitespace is out: `n` is an identifier byte, so it is skipped here too).
            if at > 0 && ident(squeezed[at - 1]) {
                continue;
            }
            found.push(origin[at]);
        }
    }
    found
}

/// The (file, function) pairs that read the beam in `files` under `src`.
fn readers_in(src: &Path, files: &[&str]) -> BTreeSet<(String, String)> {
    let mut readers = BTreeSet::new();
    for file in files {
        let source = std::fs::read_to_string(src.join(file)).expect("source");
        let mut code = code_only(&source);
        code.truncate(tests_start(&code));
        let fns = functions(&code);
        for at in reads(&code) {
            let function = fns
                .iter()
                .rev()
                .find(|(start, _)| *start < at)
                .map_or("<module>".to_owned(), |(_, name)| name.clone());
            readers.insert((file.to_string(), function));
        }
    }
    readers
}

#[test]
fn only_the_beams_forms_read_it() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let readers = readers_in(&src, SCANNED);
    let allowed: BTreeSet<(String, String)> = READERS
        .iter()
        .map(|(file, function)| (file.to_string(), function.to_string()))
        .collect();
    let strays: Vec<_> = readers.difference(&allowed).collect();
    assert!(
        strays.is_empty(),
        "the beam is read outside its forms: {strays:?}"
    );
    // Nor is the list stale: every allow-listed form still draws the beam.
    let unused: Vec<_> = allowed.difference(&readers).collect();
    assert!(
        unused.is_empty(),
        "allow-listed but not reading the beam: {unused:?}"
    );
}

#[test]
fn the_scanner_finds_reads_however_they_are_written() {
    let dir = std::env::temp_dir().join(format!("beam-readers-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("temp dir");
    let sample = r#"
pub(in crate::screens) const fn tile(ui: &Ui) {
    let colour = accent
        .beam (Theme::Dark);
}
async fn pill() { theme::beam_ring(
    id, on, r, b, child) }
pub(crate) unsafe fn strip() { let w = tokens::BEAM_W; }
fn quiet() {
    // ui.beam() in a comment
    let s = "ui.beam()";
    let lightbeam = lightbeam(1);
}
fn beam() -> u32 { 0 }
#[cfg(test)]
#[allow(dead_code)]
mod tests {
    fn hidden() { ui.beam(); }
}
"#;
    std::fs::write(dir.join("sample.rs"), sample).expect("write");
    let found = readers_in(&dir, &["sample.rs"]);
    let want: BTreeSet<(String, String)> = ["tile", "pill", "strip"]
        .iter()
        .map(|f| ("sample.rs".to_owned(), f.to_string()))
        .collect();
    assert_eq!(found, want);
    let _ = std::fs::remove_dir_all(&dir);
}
