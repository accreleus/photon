#!/usr/bin/env python3
"""Fail on a colour, size, radius, spacing, opacity or duration literal in Photon's GPUI view code.

The design language (docs/spec/photon-design-language.md §6, "Visual design") requires that view
code reads every such value from the token module: `design/tokens.json` + `design/photon.tokens.json`
compiled by `shells/photon/build.rs` into `src/design.rs`, mapped onto GPUI by `src/theme.rs`.
A value the tokens do not carry is added to `design/photon.tokens.json`, never written in a view.
This scans the view files (VIEW_FILES below) for

  color-literal     rgb(0x…) / rgba(0x…) / color(0x…) / hsla(…) / gpui's named colours
                    (white(), black(), red(), green(), blue(), yellow(), opaque_grey(…))
  length-literal    px(N) with N other than 0, 1 or 2 (1–2 pt hairlines are allowed by §3.1);
                    GPUI's numbered sizing shorthands (`.p_4()`, `.gap_2()`, `.w_8()`,
                    `.w_1_2()`, `.border_3()`, `.rounded_md()`) and text sizes (`.text_sm()` …)
  float-literal     any other float literal (a radius, an angle, a factor, an opacity, literal
                    arithmetic such as `S2 + 2.0` or `TILE_W * 0.7`), except 0.0 and 1.0 (the
                    ends of a range: gradient stops, opacity off and on)
  duration-literal  Duration::from_millis(N) / from_secs(N) / from_secs_f32(N)
  named-literal     a view-local `const NAME: f32 = 12.0;` (a token instead)

The beam's allow-list (§1.1: only its forms read it) is a Rust unit test,
`theme::beam_readers_tests::only_the_beams_forms_read_it`.

Comments are ignored, and so is a file's `#[cfg(test)] mod …` from there on. No baseline: a
view file with any literal fails.

Usage:
    scripts/check/check-photon-view-literals.py              check
    scripts/check/check-photon-view-literals.py --self-test  run the matchers against samples
"""
from __future__ import annotations

import re
import sys
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[2]
SRC = REPO_ROOT / "shells/photon/src"
VIEW_FILES = [
    "account_view.rs",
    "screens.rs",
    "home_view.rs",
    "library_view.rs",
    "game_view.rs",
    "loader_view.rs",
    "hud_view.rs",
    "keyboard_view.rs",
    "touch_view.rs",
    "view.rs",
    "elements.rs",
    "kit.rs",
    "play_view.rs",
    "setup_view.rs",
]

SPACING = r"(?:p|px|py|pt|pb|pl|pr|m|mx|my|mt|mb|ml|mr|gap|gap_x|gap_y|w|h|size|min_w|min_h|max_w|max_h|top|left|right|bottom|inset)"
RULES = {
    "color-literal": [
        re.compile(r"\b(?:rgba?|color)\(\s*0x"),
        re.compile(r"\bhsla?\("),
        re.compile(r"\b(?:gpui::)?(?:white|black|red|green|blue|yellow)\(\)"),
        re.compile(r"\bopaque_grey\("),
    ],
    "length-literal": [
        re.compile(r"\bpx\(\s*(?!(?:0|1|2)(?:\.0*)?\s*\))-?\d"),
        # Zero (`.min_w_0()`) and `_px` (a 1 pt hairline) are not design values.
        re.compile(r"\." + SPACING + r"_(?:[1-9]\d*(?:p\d+)?|0p\d+|\d+_\d+)\(\)"),
        re.compile(r"\.rounded(?:_[tblr]{1,2})?_(?:xs|sm|md|lg|xl|2xl|3xl)\(\)"),
        re.compile(r"\.text_(?:xs|sm|base|lg|xl|\dxl)\(\)"),
        # `border_1` is the hairline; anything thicker is a design value.
        re.compile(r"\.border_(?:[tblrxy]_)?(?:[2-9]|\d{2,})\(\)"),
    ],
    "float-literal": [
        # A float literal (`28.0`, `.5` is not Rust), other than 0.0 and 1.0, and not inside an
        # identifier or a version string. `px(2.0)` is a hairline: excused below.
        re.compile(r"(?<![\w.])(?!(?:0|1)\.0+(?![\d_]))\d[\d_]*\.\d[\d_]*(?:f32|f64)?(?![\w.])"),
    ],
    "named-literal": [
        re.compile(r"^\s*(?:pub(?:\([^)]*\))?\s+)?const\s+[A-Z_0-9]+\s*:\s*(?:f32|f64|u32|u64|Duration)\s*=\s*-?\d"),
    ],
    "duration-literal": [
        re.compile(r"\bDuration::from_(?:millis|secs|secs_f32|secs_f64|micros)\(\s*\d"),
    ],
}

# A hairline written as a float inside px(): allowed by §3.1, not a float-literal hit.
HAIRLINE = re.compile(r"\bpx\(\s*-?[12]\.0+\s*\)")
TEST_MODULE = re.compile(r"#\[cfg\(test\)\]\s*(?:#\[[^\]]*\]\s*)*(?:pub(?:\([^)]*\))?\s+)?mod\b")


def strip_comments(source: str) -> str:
    """Blank out // and /* */ comments and the insides of string literals, keeping line
    structure (a string's text is not code: "1.5x" in a label is not a literal)."""
    out, i, n = [], 0, len(source)
    while i < n:
        c = source[i]
        if c == '"':
            out.append(c)
            i += 1
            while i < n and source[i] != '"':
                if source[i] == "\\" and i + 1 < n:
                    out.append(" " + ("\n" if source[i + 1] == "\n" else " "))
                    i += 2
                    continue
                out.append("\n" if source[i] == "\n" else " ")
                i += 1
            if i < n:
                out.append('"')
                i += 1
            continue
        if source.startswith("//", i):
            while i < n and source[i] != "\n":
                i += 1
            continue
        if source.startswith("/*", i):
            end = source.find("*/", i + 2)
            end = n if end == -1 else end + 2
            out.append("".join("\n" if ch == "\n" else " " for ch in source[i:end]))
            i = end
            continue
        out.append(c)
        i += 1
    return "".join(out)


def without_tests(text: str) -> str:
    """`text` up to its `#[cfg(test)] mod` (an attribute on anything else is kept scanning)."""
    match = TEST_MODULE.search(text)
    return text[: match.start()] if match else text


def scan_text(text: str) -> list[tuple[int, str, str]]:
    """(line, rule, excerpt) for every literal in `text` (comments already stripped)."""
    found = []
    for number, line in enumerate(without_tests(text).splitlines(), 1):
        unhaired = HAIRLINE.sub("px(_)", line)
        for rule, patterns in RULES.items():
            subject = unhaired if rule == "float-literal" else line
            for pattern in patterns:
                for match in pattern.finditer(subject):
                    found.append((number, rule, match.group(0)))
    return found


def self_test() -> int:
    cases = [
        (".size(px(8.0))", ["length-literal", "float-literal"]),
        (".border_1().h(px(1.0))", []),
        (".gap(px(2.0))", []),
        (".mt(px(-4.0))", ["length-literal", "float-literal"]),
        (".w(px(0.))", []),
        (".text_size(px(11.5))", ["length-literal", "float-literal"]),
        (".p_4()", ["length-literal"]),
        (".gap_2()", ["length-literal"]),
        (".w_1_2()", ["length-literal"]),
        (".rounded_md()", ["length-literal"]),
        (".text_sm()", ["length-literal"]),
        (".border_2()", ["length-literal"]),
        (".border_b_1()", []),
        (".rounded_full()", []),
        (".size_full()", []),
        (".w_full()", []),
        (".min_w_0()", []),
        (".h_px()", []),
        (".w_0p5()", ["length-literal"]),
        ("rgba(0x00000080)", ["color-literal"]),
        ("color(0x112233ff)", ["color-literal"]),
        ("gpui::white()", ["color-literal"]),
        ("color(tokens::ACCENT)", []),
        ("gpui::transparent_black()", []),
        ("Animation::new(Duration::from_millis(1200))", ["duration-literal"]),
        ("Animation::new(theme::ms(tokens::GLINT))", []),
        ("len(tokens::S4)", []),
        ("// .size(px(8.0))", []),
        ("const LOGO_H: f32 = 56.0;", ["named-literal", "float-literal"]),
        ("pub(super) const W: u32 = 3;", ["named-literal"]),
        ("const W: f32 = tokens::S4;", []),
        ("ringed(id, 28.0, ui, x)", ["float-literal"]),
        ("pulsating_between(0.6, 1.0)", ["float-literal"]),
        ("linear_color_stop(c, 0.0), linear_color_stop(d, 1.0)", []),
        ("len(tokens::S2 + 2.0)", ["float-literal"]),
        ("px(TILE_W * 0.7)", ["float-literal"]),
        (".opacity(0.5)", ["float-literal"]),
        (".opacity(1.0)", []),
        ('.child("1.5x")', []),
        ("let v = tokens::T_XS; index + 1", []),
        ("#[cfg(test)]\nfn helper() { px(9.0) }", ["length-literal", "float-literal"]),
        ("#[cfg(test)]\n#[allow(dead_code)]\nmod tests { px(9.0) }", []),
    ]
    bad = []
    for src, want in cases:
        got = sorted(rule for _, rule, _ in scan_text(strip_comments(src)))
        if got != sorted(want):
            bad.append((src, want, got))
    for src, want, got in bad:
        print(f"SELF-TEST FAIL: {src!r}: want {want}, got {got}", file=sys.stderr)
    print("photon view literals self-test: " + ("FAILED" if bad else f"{len(cases)} cases passed"))
    return 1 if bad else 0


def main(argv: list[str]) -> int:
    if "--self-test" in argv:
        return self_test()
    failures = []
    for name in VIEW_FILES:
        path = SRC / name
        text = strip_comments(path.read_text())
        for line, rule, excerpt in scan_text(text):
            failures.append(f"shells/photon/src/{name}:{line}: {rule}: {excerpt}")
    if failures:
        print("ERROR: design literals in Photon view code (add a token to design/photon.tokens.json):", file=sys.stderr)
        for line in failures:
            print(f"  {line}", file=sys.stderr)
        print(f"{len(failures)} literals", file=sys.stderr)
        return 1
    print(f"photon view literals: OK ({len(VIEW_FILES)} view files, no literal)")
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
