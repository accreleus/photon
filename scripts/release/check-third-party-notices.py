#!/usr/bin/env python3
"""Check generated THIRD-PARTY-NOTICES.txt for cargo-about template placeholders (#171).

Usage:
  scripts/release/check-third-party-notices.py <notices-file>
  scripts/release/check-third-party-notices.py --strip-audited <tsv-file> <notices-file>

Default mode inspects <notices-file> and exits non-zero if any licence section contains a
placeholder emitted by cargo-about's generic SPDX fallback (e.g. `<year>`, `<copyright holders>`,
`<owner>`, `<organization>`, `<program>`, `<name of author>`, `<yyyy>`, `<name of copyright owner>`,
or bracketed `[yyyy]`/`[name of copyright owner]` outside Apache-2.0's standard appendix). Each
error names the offending crates.

`--strip-audited <tsv-file>` strips the generic SPDX copyright placeholder line ONLY for sections
whose crates match an exact `(crate, version, spdx_id)` row in <tsv-file> (crates audited to ship
no upstream copyright notice readable by cargo-about). Unaudited crates — or bumped versions —
remain untouched so the subsequent check fails and names them.
"""
from __future__ import annotations

import argparse
import re
import sys
from pathlib import Path

SECTION_SEP = "\n" + ("=" * 80) + "\n"

# Patterns that mark a generic SPDX template placeholder rather than a real copyright notice.
# Intentionally does NOT match:
# - Apache-2.0's standard "APPENDIX: How to apply the Apache License" after END OF TERMS AND
#   CONDITIONS (stripped before scanning Apache-2.0 sections);
# - upstream disclaimers like BSD-2-Clause `IN NO EVENT SHALL <COPYRIGHT HOLDER> BE LIABLE`
#   (singular `<COPYRIGHT HOLDER>` in the warranty paragraph when the notice already carries a real
#   copyright line, as in `octets 0.3.7`);
# - real copyright lines wrapped in brackets, e.g. `Copyright (c) [2021] [Marvin Countryman]`.
PLACEHOLDER_PATTERNS: tuple[re.Pattern[str], ...] = (
    re.compile(r"<copyright holders>", re.IGNORECASE),
    re.compile(r"<year>", re.IGNORECASE),
    re.compile(r"<owner>", re.IGNORECASE),
    re.compile(r"<organization>", re.IGNORECASE),
    re.compile(r"<program>", re.IGNORECASE),
    re.compile(r"<name of author>", re.IGNORECASE),
    re.compile(r"<yyyy>", re.IGNORECASE),
    re.compile(r"<name of copyright owner>", re.IGNORECASE),
    re.compile(r"<one line to give the program's name[^>]*>", re.IGNORECASE),
    re.compile(r"\[yyyy\]", re.IGNORECASE),
    re.compile(r"\[name of copyright owner\]", re.IGNORECASE),
    re.compile(r"\[year\]", re.IGNORECASE),
    re.compile(r"\[fullname\]", re.IGNORECASE),
    re.compile(r"\bCopyright\s+(?:\(c\)\s+)?<[^>]+>", re.IGNORECASE),
)

# Exact generic SPDX copyright placeholder lines emitted by cargo-about's fallback texts.
FALLBACK_COPYRIGHT_LINE_RE = re.compile(
    r"^\s*Copyright\s+(?:\(c\)\s+)?(?:<year>\s+<copyright holders>|<year>\s+<owner>\.?)\s*$",
    re.IGNORECASE,
)

HEADER_RE = re.compile(r"^(?P<name>.+?)\s+\((?P<id>[^()]+)\)\s*$")
USED_BY_RE = re.compile(r"^  - (?P<crate>\S+)\s+(?P<version>\S+)(?:\s+<[^>]+>)?\s*$")


def load_audited_tsv(path: Path) -> set[tuple[str, str, str]]:
    """Load `(crate, version, spdx_id)` tuples from `no-upstream-copyright.tsv`."""
    audited: set[tuple[str, str, str]] = set()
    for lineno, raw in enumerate(path.read_text(encoding="utf-8").splitlines(), 1):
        line = raw.strip()
        if not line or line.startswith("#"):
            continue
        parts = raw.split("\t")
        if len(parts) < 3:
            raise ValueError(f"{path}:{lineno}: expected at least 3 tab-separated columns")
        audited.add((parts[0].strip(), parts[1].strip(), parts[2].strip()))
    return audited


def parse_section(section: str) -> tuple[str, str, list[str], list[tuple[str, str, str]], str]:
    """Parse one `===...===`-delimited section into `(header, spdx_id, used_by_lines, crates, body)`."""
    lines = section.splitlines()
    header = lines[0] if lines else ""
    m = HEADER_RE.match(header)
    spdx_id = m.group("id") if m else ""

    used_by_lines: list[str] = []
    crates: list[tuple[str, str, str]] = []
    body_start = 1
    in_used_by = False

    for i, line in enumerate(lines[1:], 1):
        if line == "Used by:":
            in_used_by = True
            continue
        if in_used_by:
            if line.startswith("  - "):
                used_by_lines.append(line)
                um = USED_BY_RE.match(line)
                if um:
                    crates.append((um.group("crate"), um.group("version"), line))
                continue
            body_start = i + 1 if line == "" else i
            break
    else:
        body_start = len(lines)

    body = "\n".join(lines[body_start:])
    return header, spdx_id, used_by_lines, crates, body


def strip_fallback_placeholder_line(body: str) -> tuple[str, bool]:
    """Remove generic SPDX copyright placeholder line(s) from a fallback licence body."""
    lines = body.splitlines()
    out: list[str] = []
    removed = False
    skip_next_blank = False
    for line in lines:
        if FALLBACK_COPYRIGHT_LINE_RE.match(line):
            removed = True
            skip_next_blank = True
            continue
        if skip_next_blank and line.strip() == "":
            skip_next_blank = False
            continue
        skip_next_blank = False
        out.append(line)
    result = "\n".join(out)
    if body.endswith("\n"):
        result += "\n"
    return result, removed


def strip_audited_placeholders(text: str, audited: set[tuple[str, str, str]]) -> str:
    """Strip SPDX placeholder copyright lines ONLY for exact `(crate, version, spdx_id)` entries."""
    parts = text.split(SECTION_SEP)
    if len(parts) <= 1:
        return text

    new_parts = [parts[0]]
    for section in parts[1:]:
        header, spdx_id, used_by_lines, crates, body = parse_section(section)
        if not crates or header.startswith("Photon ("):
            new_parts.append(section)
            continue

        stripped_body, had_placeholder_line = strip_fallback_placeholder_line(body)
        if not had_placeholder_line:
            new_parts.append(section)
            continue

        audited_lines = [
            raw_line
            for name, ver, raw_line in crates
            if (name, ver, spdx_id) in audited
        ]
        unaudited_lines = [
            raw_line
            for name, ver, raw_line in crates
            if (name, ver, spdx_id) not in audited
        ]

        if not audited_lines:
            new_parts.append(section)
            continue

        if unaudited_lines:
            new_parts.append(
                f"{header}\n\nUsed by:\n" + "\n".join(unaudited_lines) + "\n\n" + body
            )
        new_parts.append(
            f"{header}\n\nUsed by:\n" + "\n".join(audited_lines) + "\n\n" + stripped_body
        )

    return SECTION_SEP.join(new_parts)


def find_placeholders(text: str) -> list[dict[str, object]]:
    """Return a list of offending sections: `[{header, spdx_id, crates, placeholders}]`."""
    parts = text.split(SECTION_SEP)
    findings: list[dict[str, object]] = []

    for section in parts[1:]:
        header, spdx_id, _, crates, body = parse_section(section)
        if header.startswith("Photon ("):
            continue

        scan_body = body
        if spdx_id == "Apache-2.0":
            scan_body = body.split("END OF TERMS AND CONDITIONS", 1)[0]

        hits: list[str] = []
        for pat in PLACEHOLDER_PATTERNS:
            for m in pat.finditer(scan_body):
                tok = m.group(0)
                if tok not in hits:
                    hits.append(tok)

        if hits:
            crate_labels = [f"{name} {ver}" for name, ver, _ in crates]
            findings.append(
                {
                    "header": header,
                    "spdx_id": spdx_id,
                    "crates": crate_labels,
                    "placeholders": hits,
                }
            )

    return findings


def check_file(path: Path) -> tuple[int, list[str]]:
    text = path.read_text(encoding="utf-8")
    findings = find_placeholders(text)
    if not findings:
        return 0, []

    errors: list[str] = []
    total_crates = 0
    for f in findings:
        crates = f["crates"]
        assert isinstance(crates, list)
        placeholders = f["placeholders"]
        assert isinstance(placeholders, list)
        total_crates += len(crates)
        crate_str = ", ".join(crates) if crates else "<unknown crate>"
        ph_str = ", ".join(placeholders)
        errors.append(
            f"ERROR: third-party notices placeholder ({ph_str}) in {f['header']} "
            f"for {len(crates)} crate(s): {crate_str}"
        )
    errors.append(
        f"ERROR: {path} contains {len(findings)} section(s) / {total_crates} crate(s) "
        "with licence template placeholders; add `[<crate>.clarify]` entries in "
        "packaging/licenses/about.toml (or, if upstream ships no copyright notice at all, "
        "record the locked version in packaging/licenses/no-upstream-copyright.tsv)."
    )
    return 1, errors


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--strip-audited",
        type=Path,
        default=None,
        help="Strip SPDX placeholder lines for audited crates listed in TSV before exiting",
    )
    parser.add_argument("notices", type=Path, help="Path to generated THIRD-PARTY-NOTICES.txt")
    args = parser.parse_args(argv)

    if args.strip_audited is not None:
        audited = load_audited_tsv(args.strip_audited)
        with args.notices.open("r", encoding="utf-8", newline="") as fh:
            original = fh.read()
        updated = strip_audited_placeholders(original, audited)
        with args.notices.open("w", encoding="utf-8", newline="") as fh:
            fh.write(updated)
        return 0

    code, errors = check_file(args.notices)
    for err in errors:
        print(err, file=sys.stderr)
    return code


if __name__ == "__main__":
    raise SystemExit(main())
