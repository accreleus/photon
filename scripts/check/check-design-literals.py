#!/usr/bin/env python3
"""Fail on a new literal colour or font size in the macOS SwiftUI views (ACC-51 / P06-023).

Native code reads design values only from the generated `PhotonTokens` (see scripts/design/README.md).
This is the gate that keeps it so: it scans `shells/macos/Sources/QuasarClient/Views/**/*.swift` for

  color-literal      Color(hex:), Color(red:/white:/hue:/.sRGB/.displayP3 ...), Color(.init(red: ...)),
                     Color(uiColor:), Color(cgColor:), NSColor(...) and UIColor(...) (except
                     `named:` asset lookups), and "#RRGGBB" / "#RRGGBBAA" string literals
  font-size-literal  .system(size: N ...), .custom("Family", size: N ...), .custom(..., fixedSize: N)

Comments are ignored. Existing offenders are listed in scripts/check/design-literals-baseline.json as
a per-file, per-rule count, so the check passes today and fails when a file gains a literal (or a
new file has any). The baseline is a ratchet: when a file has fewer literals than recorded, the check
still passes and says the baseline can be tightened. Do not raise a number to make a change pass;
use a PhotonTokens value instead. Known gap of a count ratchet: removing one literal and adding
another of the same rule in the same file nets to zero and passes; review such diffs by eye. Migrating a view and lowering its count is the intended direction.

Usage:
    scripts/check/check-design-literals.py                    check
    scripts/check/check-design-literals.py --update-baseline  rewrite the baseline to current counts
                                                              (review the diff: it should only shrink)
    scripts/check/check-design-literals.py --self-test        run the rule matchers against samples
"""
from __future__ import annotations

import json
import re
import sys
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[2]
VIEWS_DIR = REPO_ROOT / "shells/macos/Sources/QuasarClient/Views"
BASELINE = REPO_ROOT / "scripts/check/design-literals-baseline.json"

RULES = {
    "color-literal": [
        re.compile(r"\bColor\(\s*hex\s*:"),
        re.compile(r"\bColor\(\s*(red|white|hue|uiColor|cgColor|\.sRGB|\.displayP3|\.sRGBLinear|\.genericGamma)\b"),
        re.compile(r"\bColor\(\s*\.init\(\s*(red|white|hue)\b"),
        # NSColor(named:) / UIColor(named:) look up an asset-catalog colour, not a literal.
        re.compile(r"\b(NS|UI)Color\((?!\s*named\s*:)"),
        re.compile(r'"#[0-9A-Fa-f]{6}(?:[0-9A-Fa-f]{2})?"'),
    ],
    "font-size-literal": [
        re.compile(r"\.system\(\s*size\s*:"),
        re.compile(r"\.custom\([^)]*\b(size|fixedSize)\s*:"),
    ],
}


def strip_comments(source: str) -> str:
    """Blank out // and /* */ comments, keeping line structure and string literals intact."""
    out, i, n = [], 0, len(source)
    in_string = False
    while i < n:
        c = source[i]
        if in_string:
            out.append(c)
            if c == "\\" and i + 1 < n:
                out.append(source[i + 1])
                i += 1
            elif c == '"':
                in_string = False
        elif c == '"':
            in_string = True
            out.append(c)
        elif source.startswith("//", i):
            while i < n and source[i] != "\n":
                i += 1
            continue
        elif source.startswith("/*", i):
            end = source.find("*/", i + 2)
            end = n if end == -1 else end + 2
            out.append("".join("\n" if ch == "\n" else " " for ch in source[i:end]))
            i = end
            continue
        else:
            out.append(c)
        i += 1
    return "".join(out)


def count_literals(source: str) -> dict[str, int]:
    text = strip_comments(source)
    counts = {}
    for rule, patterns in RULES.items():
        n = sum(len(p.findall(text)) for p in patterns)
        if n:
            counts[rule] = n
    return counts


def scan() -> dict[str, dict[str, int]]:
    found = {}
    for path in sorted(VIEWS_DIR.rglob("*.swift")):
        counts = count_literals(path.read_text())
        if counts:
            found[str(path.relative_to(REPO_ROOT))] = counts
    return found


def self_test() -> int:
    cases = [
        ('Color(hex: "#6A45F5")', {"color-literal": 2}),  # the call and the hex string
        ("Color(red: 0.1, green: 0.2, blue: 0.3)", {"color-literal": 1}),
        ("NSColor(srgbRed: 0.1, green: 0, blue: 0, alpha: 1)", {"color-literal": 1}),
        (".font(.system(size: 12, weight: .bold))", {"font-size-literal": 1}),
        ('.font(.custom("IBM Plex Sans", size: 14))', {"font-size-literal": 1}),
        ("// Color(hex: \"#FFFFFF\") .system(size: 9)", {}),
        ("/* .system(size: 9) */ let x = 1", {}),
        (".font(.system(.body))", {}),
        ("Color.white.opacity(0.5)", {}),
        ("Color(hue: 0.5, saturation: 1, brightness: 1)", {"color-literal": 1}),
        ("Color(.init(red: 0.1, green: 0.2, blue: 0.3))", {"color-literal": 1}),
        ("Color(uiColor: .red)", {"color-literal": 1}),
        ("Color(cgColor: c)", {"color-literal": 1}),
        ('NSColor(named: "Accent")', {}),
        ("PhotonTokens.Colors.accent.color(for: scheme)", {}),
    ]
    bad = [(src, want, count_literals(src)) for src, want, in cases if count_literals(src) != want]
    for src, want, got in bad:
        print(f"SELF-TEST FAIL: {src!r}: want {want}, got {got}", file=sys.stderr)
    print("design-literals self-test: " + ("FAILED" if bad else f"{len(cases)} cases passed"))
    return 1 if bad else 0


def main(argv: list[str]) -> int:
    if "--self-test" in argv:
        return self_test()
    found = scan()
    if "--update-baseline" in argv:
        BASELINE.write_text(json.dumps(found, indent=2, sort_keys=True) + "\n")
        total = sum(sum(c.values()) for c in found.values())
        print(f"wrote {BASELINE.relative_to(REPO_ROOT)}: {len(found)} files, {total} literals")
        return 0
    if not BASELINE.is_file():
        print(f"ERROR: {BASELINE.relative_to(REPO_ROOT)} is missing; run with --update-baseline", file=sys.stderr)
        return 1
    baseline = json.loads(BASELINE.read_text())
    failures, shrunk = [], []
    for path, counts in found.items():
        for rule, n in counts.items():
            allowed = baseline.get(path, {}).get(rule, 0)
            if n > allowed:
                failures.append(f"{path}: {n} {rule} (baseline allows {allowed})")
    for path, counts in baseline.items():
        for rule, allowed in counts.items():
            if found.get(path, {}).get(rule, 0) < allowed:
                shrunk.append(f"{path}: {rule} {found.get(path, {}).get(rule, 0)} < baseline {allowed}")
    if failures:
        print("ERROR: literal colours / font sizes in macOS views beyond the baseline:", file=sys.stderr)
        for line in failures:
            print(f"  {line}", file=sys.stderr)
        print("Use PhotonTokens (shells/apple-shared/.../Theme/PhotonTokens.swift) instead; see scripts/design/README.md.", file=sys.stderr)
        return 1
    total = sum(sum(c.values()) for c in found.values())
    print(f"design literals: OK ({total} baselined literals in {len(found)} files, none new)")
    if shrunk:
        print("note: the baseline can be tightened (run --update-baseline and commit):")
        for line in shrunk:
            print(f"  {line}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
