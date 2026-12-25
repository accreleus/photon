#!/usr/bin/env python3
"""Add and check the notices that cargo-about cannot collect (#63).

Usage:
  scripts/release/embedded_notices.py --apply <embedded-notices.tsv> <notices-file>
  scripts/release/embedded_notices.py <notices-file>

cargo-about reads one licence file per crate. That misses two things in the crates Photon takes from
git: a crate whose licence file is broken upstream is listed under a bare Apache-2.0 text without its
copyright line, and code of another project inside a crate is not listed at all.

`--apply` rewrites <notices-file> with the verbatim texts in `packaging/licenses/embedded-notices.tsv`
(format there), then checks it. Without it the file is only checked. The check fails when
- a crate copied from Zed is listed without Zed's copyright line;
- any other gpui crate is listed under an Apache-2.0 text without a copyright line;
- a crate that contains code of another project is listed and that project's notice is not there.

The check does not read the TSV, so a deleted or outdated row fails too. No network access.
"""
from __future__ import annotations

import argparse
import hashlib
import re
import sys
from dataclasses import dataclass
from pathlib import Path

SECTION_SEP = "\n" + ("=" * 80) + "\n"
USED_BY_RE = re.compile(r"^  - (?P<crate>\S+)\s+(?P<version>\S+)(?:\s+<(?P<url>[^>]+)>)?\s*$")
# "  * ", not "  - ": these lines are not crate entries, and other tools count and parse those.
CONTAINED_RE = re.compile(r"^  \* (?P<crate>\S+) (?P<version>[^\s:]+): ")
EMBEDDED_TITLE = "code of another project inside a crate"

ZED_LINE = "Copyright 2022 - 2025 Zed Industries, Inc."
# The crates of the fork's gpui/crates directory, each of them copied from Zed (its README's table).
ZED_CRATES = frozenset(
    {
        "sotf-collections",
        "sotf-derive_refineable",
        "sotf-gpui-toolkit-bench-metrics",
        "sotf-gpui-toolkit-gpui",
        "sotf-gpui-toolkit-gpui-apple",
        "sotf-gpui-toolkit-gpui-linux",
        "sotf-gpui-toolkit-gpui-macos",
        "sotf-gpui-toolkit-gpui-macros",
        "sotf-gpui-toolkit-gpui-web",
        "sotf-gpui-toolkit-gpui-wgpu",
        "sotf-gpui-toolkit-gpui-windows",
        "sotf-gpui-toolkit-http-client",
        "sotf-gpui-toolkit-path",
        "sotf-gpui-toolkit-perf",
        "sotf-gpui-toolkit-scheduler",
        "sotf-gpui-toolkit-sum-tree",
        "sotf-gpui-toolkit-util",
        "sotf-gpui-toolkit-util-macros",
        "sotf-gpui_shared_string",
        "sotf-gpui_util",
        "sotf-refineable",
    }
)

MICROSOFT_LINE = "Copyright (c) Microsoft Corporation. All rights reserved."
ORBS_LINE = "Copyright (c) 2026 Jakub Antalik"
# Crate -> the copyright lines of the code of other projects inside it.
EMBEDDED_LINES: dict[str, tuple[str, ...]] = {
    "gpui-ui-kit": (ORBS_LINE,),
    "sotf-gpui-toolkit-gpui": (MICROSOFT_LINE,),
    "sotf-gpui-toolkit-gpui-wgpu": (MICROSOFT_LINE,),
    "sotf-gpui-toolkit-gpui-windows": (MICROSOFT_LINE,),
}

# A real copyright line. The Apache-2.0 appendix's "Copyright [yyyy] [name of copyright owner]" and
# SPDX placeholders have no year, "(c)" or "©" after the word, or have "<" after "(c)".
COPYRIGHT_RE = re.compile(r"^\s*Copyright\s+(?:(?:\(c\)|©)\s*[^\s<\[{]|\d{4})", re.IGNORECASE)


@dataclass(frozen=True)
class Row:
    kind: str  # "licence" or "embedded"
    crate: str
    version: str
    spdx_id: str
    text: str
    covers: str
    source: str


@dataclass
class Section:
    header: str
    used_by: list[str]  # the "  - crate version <url>" lines
    body: str

    @property
    def spdx_id(self) -> str:
        m = re.search(r"\(([^()]+)\)\s*$", self.header)
        return m.group(1) if m else ""

    def crates(self) -> list[tuple[str, str, str]]:
        """`(crate, version, url)` of each "Used by" line; raises when one is not understood."""
        out = []
        for line in self.used_by:
            m = USED_BY_RE.match(line)
            if m is None:
                raise ValueError(f"section {self.header!r}: 'Used by' line not understood: {line!r}")
            out.append((m.group("crate"), m.group("version"), m.group("url") or ""))
        return out

    def render(self) -> str:
        return f"{self.header}\n\nUsed by:\n" + "\n".join(self.used_by) + "\n\n" + self.body


def parse_section(text: str) -> Section | None:
    """Parse one of cargo-about's sections; None for any other (it has no "Used by" list)."""
    header, sep, rest = text.partition("\n\nUsed by:\n")
    if not sep or "\n" in header:
        return None
    used, sep, body = rest.partition("\n\n")
    return Section(header, used.splitlines(), body) if sep else None


def load_rows(path: Path) -> list[Row]:
    """Load the TSV and verify the SHA-256 of every file it names."""
    rows: list[Row] = []
    seen: set[tuple[str, ...]] = set()
    for lineno, raw in enumerate(path.read_text(encoding="utf-8").splitlines(), 1):
        if not raw.strip() or raw.startswith("#"):
            continue
        parts = [p.strip() for p in raw.split("\t")]
        if len(parts) != 8 or not all(parts):
            raise ValueError(f"{path}:{lineno}: expected 8 non-empty tab-separated columns")
        kind, crate, version, spdx_id, rel_path, expected_sha, covers, source = parts
        if kind not in ("licence", "embedded"):
            raise ValueError(f"{path}:{lineno}: kind {kind!r} is not 'licence' or 'embedded'")
        key = (kind, crate, version, rel_path)
        if key in seen:
            raise ValueError(f"{path}:{lineno}: duplicate entry for {key}")
        seen.add(key)
        vendor_file = path.parent / rel_path
        if not vendor_file.is_file():
            raise ValueError(f"{path}:{lineno}: missing vendored licence file {vendor_file}")
        data = vendor_file.read_bytes()
        actual_sha = hashlib.sha256(data).hexdigest()
        if actual_sha != expected_sha:
            raise ValueError(
                f"{path}:{lineno}: SHA-256 mismatch for {rel_path}: "
                f"expected {expected_sha}, got {actual_sha}"
            )
        text = data.decode("utf-8").replace("\r\n", "\n").rstrip("\n") + "\n"
        rows.append(Row(kind, crate, version, spdx_id, text, covers, source))
    return rows


def _same_text(a: str, b: str) -> bool:
    return a.strip("\n") == b.strip("\n")


def _apply_licence_rows(parts: list[str], rows: list[Row]) -> list[str]:
    """Move each crate with a `licence` row out of its section into the one with the row's text."""
    by_key = {(r.crate, r.version, r.spdx_id): r for r in rows if r.kind == "licence"}
    out: list[str | Section] = []
    moved: list[tuple[str, Row, str, int]] = []  # (header, row, "Used by" line, index in `out`)
    for text in parts:
        section = parse_section(text)
        if section is None:
            out.append(text)
            continue
        keep: list[str] = []
        here: list[tuple[str, Row, str, int]] = []
        for line, (crate, version, _) in zip(section.used_by, section.crates()):
            row = by_key.get((crate, version, section.spdx_id))
            if row is None or _same_text(section.body, row.text):
                keep.append(line)
            else:
                here.append((section.header, row, line, len(out)))
        if not here:
            out.append(section)
            continue
        section.used_by = keep
        out.append(section)
        moved.extend(here)

    inserted: dict[int, list[Section]] = {}
    for header, row, line, index in moved:
        candidates = [s for s in out if isinstance(s, Section)]
        candidates += [s for group in inserted.values() for s in group]
        target = next(
            (s for s in candidates if s.header == header and _same_text(s.body, row.text)), None
        )
        if target is None:
            target = Section(header, [], row.text)
            inserted.setdefault(index, []).append(target)
        target.used_by.append(line)

    result: list[str] = []
    for index, item in enumerate(out):
        if isinstance(item, str):
            result.append(item)
        elif item.used_by:
            result.append(item.render())
        result.extend(s.render() for s in inserted.get(index, []))
    return result


def _embedded_sections(rows: list[Row], present: set[tuple[str, str]]) -> list[str]:
    """One section per notice text, naming each listed crate that contains such code."""
    grouped: dict[tuple[str, str, str], list[Row]] = {}
    for row in rows:
        if row.kind == "embedded" and (row.crate, row.version) in present:
            grouped.setdefault((row.spdx_id, row.text, row.source), []).append(row)
    sections = []
    for (spdx_id, text, source), group in grouped.items():
        lines = "\n".join(f"  * {r.crate} {r.version}: {r.covers}" for r in group)
        sections.append(
            f"{spdx_id}: {EMBEDDED_TITLE}\n\nContained in:\n{lines}\n\nNotice from: {source}\n\n{text}"
        )
    return sections


def apply_rows(text: str, rows: list[Row]) -> str:
    """Apply every row whose exact `(crate, version)` is listed in `text`."""
    head, *parts = text.split(SECTION_SEP)
    present = {
        (crate, version)
        for section in map(parse_section, parts)
        if section is not None
        for crate, version, _ in section.crates()
    }
    parts = _apply_licence_rows(parts, rows)
    # A second run finds its own sections and adds none.
    parts += [s for s in _embedded_sections(rows, present) if s not in parts]
    return SECTION_SEP.join([head, *parts])


def find_missing(text: str) -> list[str]:
    """Return one error for each crate in `text` whose notice is missing."""
    errors: list[str] = []
    listed: list[tuple[str, str]] = []
    # Copyright lines of the embedded sections, per `(crate, version)` they name.
    contained: dict[tuple[str, str], set[str]] = {}

    for part in text.split(SECTION_SEP)[1:]:
        lines = [line.strip() for line in part.splitlines()]
        section = parse_section(part)
        if section is None:
            if EMBEDDED_TITLE in part.partition("\n")[0]:
                for raw in part.splitlines():
                    m = CONTAINED_RE.match(raw)
                    if m:
                        contained.setdefault((m["crate"], m["version"]), set()).update(lines)
            continue
        body = section.body.splitlines()
        has_zed = any(line.strip() == ZED_LINE for line in body)
        has_any = any(COPYRIGHT_RE.match(line) for line in body)
        for crate, version, url in section.crates():
            listed.append((crate, version))
            if crate in ZED_CRATES:
                if not has_zed:
                    errors.append(
                        f"{crate} {version} is listed without '{ZED_LINE}' "
                        f"(the text is {section.spdx_id})"
                    )
            elif section.spdx_id == "Apache-2.0" and not has_any:
                if "gpui" in crate or crate.startswith("sotf-") or "sotf-3rdparties" in url:
                    errors.append(
                        f"{crate} {version} is listed under an Apache-2.0 text without a "
                        "copyright line"
                    )

    for crate, version in dict.fromkeys(listed):
        for line in EMBEDDED_LINES.get(crate, ()):
            if line not in contained.get((crate, version), set()):
                errors.append(
                    f"{crate} {version} contains code of another project, and its notice "
                    f"('{line}') is missing"
                )
    return errors


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description="Add and check notices cargo-about cannot collect.")
    parser.add_argument("--apply", type=Path, metavar="TSV", help="add the notices this TSV lists")
    parser.add_argument("notices_file", type=Path)
    args = parser.parse_args(argv)

    try:
        # Bytes, not text mode: some upstream texts have CRLF line endings, which stay as they are.
        text = args.notices_file.read_bytes().decode("utf-8")
        if args.apply is not None:
            text = apply_rows(text, load_rows(args.apply))
            args.notices_file.write_bytes(text.encode("utf-8"))
        errors = find_missing(text)
    except (OSError, ValueError) as exc:
        print(f"ERROR: {exc}", file=sys.stderr)
        return 1
    for err in errors:
        print(f"ERROR: {err}", file=sys.stderr)
    if errors:
        print(
            "       After a version change, compare the crate with its source again and update "
            "packaging/licenses/embedded-notices.tsv.",
            file=sys.stderr,
        )
    return 1 if errors else 0


if __name__ == "__main__":
    raise SystemExit(main())
