#!/usr/bin/env python3
"""Find copyright holders that a crate names in a file cargo-about did not take (#63).

Usage:
  scripts/release/notice_sweep.py --metadata <cargo-metadata.json or -> --audited <no-notice-tsv> \
      --vendored <vendored-tsv> <notices-file>

cargo-about lists each crate under the text of one licence file. When that text names no holder, the
holder may still stand in another file of the crate, as in siphasher's COPYING. For every such crate
this reads the licence, COPYING, COPYRIGHT, NOTICE, AUTHORS and similar files in the crate's own source
(for a crate from git, also those of the directories above it) and fails when
- one of them names a holder that the crate's sections in <notices-file> do not carry;
- none does, and the crate's exact version is not listed in `no-upstream-copyright.tsv`;
- one does, although `no-upstream-copyright.tsv` lists the crate.

A crate whose sections name a holder already is left alone, except one with a `prepend` row in
`vendored-notices.tsv`: such a row is there because of these files, so all of them must be carried.

Some crates make Rust code from interface descriptions of other projects, such as Wayland's protocol files, which
have holders and licences of their own. For every crate, each file with such a description (`DESCRIPTIONS`) must be
named in a section for code of another project (`embedded-notices.tsv`) that has the crate, the file's licence and
each of its copyright lines. A file that comes with a new version fails until it has its notice, or until
`NO_CODE_FROM` says why it needs none.

It also fails when the crates of <notices-file> cannot be read, or lack the crate the build is made of
(`--root`, quasar-client-core by default).

Not covered: holders that stand only in source headers or in a README, and code made from a description that the
crate does not contain (`EMBEDDED_LINES` in embedded_notices.py has those that are known). No network access:
`cargo metadata --offline` says where the sources are.
"""
from __future__ import annotations

import argparse
import html
import json
import re
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from embedded_notices import (  # noqa: E402
    CONTAINED_RE,
    EMBEDDED_TITLE,
    ROOT_CRATE,
    SECTION_SEP,
    check_crate_list,
    parse_section,
)

NOTICE_FILE_RE = re.compile(
    r"^(?:licen[sc]es?|copying|copyrights?|notices?|authors|contributors|credits|unlicense)"
    r"(?:[-_.].*)?$",
    re.IGNORECASE,
)
SOURCE_SUFFIXES = frozenset({".rs", ".c", ".h", ".py", ".toml", ".json", ".html", ".js"})
NAME_LIST_RE = re.compile(r"^(?:authors|contributors|credits)", re.IGNORECASE)
# Files that describe an interface, from which a macro or a build script makes code.
DESCRIPTIONS = frozenset({".xml", ".proto", ".gir", ".idl", ".webidl", ".fbs", ".capnp", ".gperf", ".asn1"})
# (crate, version, file) -> why nothing of it is in a program.
NO_CODE_FROM = {
    ("freetype-sys", "0.20.1", "freetype2/builds/mac/ftlib.prj.xml"): "a project file to build FreeType with",
    ("freetype-sys", "0.20.1", "freetype2/docs/reference/sitemap.xml"): "the index of a web site",
    (
        "sotf-gpui-toolkit-gpui",
        "0.2.4",
        "resources/windows/gpui.manifest.xml",
    ): "the manifest of a Windows program",
    (
        "wayland-protocols",
        "0.32.13",
        "protocols/staging/xdg-session-management/xdg-session-management-v1.xml",
    ): "the crate's source does not name it",
}
SPDX_ID_RE = re.compile(r"SPDX-License-Identifier:\s*([^\s<\]]+)")
SKIPPED_DIRS = frozenset({".git", "target", "tests", "test", "testdata", "examples", "benches"})

# "Copyright (c) 2016 Name", "Copyright Name, 2024", "© Name", also inside a line.
HOLDER_RE = re.compile(r"(?:\bCopyright\b|\bCOPYRIGHT\b|©|\([cC]\)\s*\d{4})")
# Lines of licence prose, placeholders, and the notices of the licence texts themselves.
PROSE_RE = re.compile(
    r"copyright(?:ed)?\s+(?:and\b|or\b|notices?|holders?|owners?|licen[sc]e|law|statement|interest|"
    r"disclaimer|protection|treat|status|permission)|copyright\s*[.,;:)\"]|"
    r"\[yyyy\]|\{yyyy\}|<year>|\[year\]|\bYEAR\b|Free Software Foundation|"
    r"https?://\S*copyright",
    re.IGNORECASE,
)


def _norm(line: str) -> str:
    return " ".join(line.strip(" \t/*#;-").split())


def holder_lines(text: str) -> list[str]:
    """The lines of `text` that name a copyright holder, without comment marks."""
    return [
        _norm(line)
        for line in text.splitlines()
        if HOLDER_RE.search(line) and not PROSE_RE.search(line)
    ]


def listed_names(text: str) -> list[str]:
    """The entries of an AUTHORS-like file that has no copyright line."""
    return [_norm(line) for line in text.splitlines() if line.strip() and not line.startswith("#")]


def notice_files(crate_dir: Path, root: Path) -> list[Path]:
    """The licence and notice files in `crate_dir`, and directly in each directory up to `root`."""
    found: list[Path] = []
    pending = [crate_dir]
    while pending:
        for entry in sorted(pending.pop().iterdir()):
            if entry.is_symlink() and not entry.exists():
                continue
            if entry.is_dir():
                # A nested package brings its own licence and its own entry.
                if entry.name not in SKIPPED_DIRS and not (entry / "Cargo.toml").exists():
                    pending.append(entry)
            elif NOTICE_FILE_RE.match(entry.name) and entry.suffix not in SOURCE_SUFFIXES:
                found.append(entry)
    parent = crate_dir
    while parent != root and root in parent.parents:
        parent = parent.parent
        found += [
            e
            for e in sorted(parent.iterdir())
            if e.is_file() and NOTICE_FILE_RE.match(e.name) and e.suffix not in SOURCE_SUFFIXES
        ]
    return found


def description_files(crate_dir: Path) -> list[Path]:
    """The interface descriptions of a crate, without those of its tests and of packages inside it."""
    found: list[Path] = []
    pending = [crate_dir]
    while pending:
        for entry in sorted(pending.pop().iterdir()):
            if entry.is_symlink():
                continue
            if entry.is_dir():
                if entry.name not in SKIPPED_DIRS and not (entry / "Cargo.toml").exists():
                    pending.append(entry)
            elif entry.suffix.lower() in DESCRIPTIONS:
                found.append(entry)
    return found


def description_errors(
    text: str, packages: dict[tuple[str, str], list[tuple[Path, str]]]
) -> list[str]:
    """One error for each interface description whose notice is not, or not in full, in `text`."""
    listed: set[tuple[str, str]] = set()
    sections: dict[tuple[str, str], list[tuple[str, set[str]]]] = {}
    for part in text.split(SECTION_SEP)[1:]:
        section = parse_section(part)
        if section is not None:
            listed.update((crate, version) for crate, version, _ in section.crates())
            continue
        spdx_id, found, _ = part.partition("\n")[0].partition(f": {EMBEDDED_TITLE}")
        if found:
            lines = {_norm(line) for line in part.splitlines()}
            for m in filter(None, map(CONTAINED_RE.match, part.splitlines())):
                sections.setdefault((m["crate"], m["version"]), []).append((spdx_id, lines))
    errors: list[str] = []
    for key in sorted(listed):
        if key not in packages:
            errors.append(f"{' '.join(key)}: not in cargo metadata, so its source cannot be read")
        for crate_dir, _ in packages.get(key, ()):
            for path in description_files(crate_dir):
                name = path.relative_to(crate_dir).as_posix()
                if (*key, name) in NO_CODE_FROM:
                    continue
                label = f"{' '.join(key)}: {name}"
                have = [s for s in sections.get(key, []) if name in s[1] or f"{name}:" in s[1]]
                if not have:
                    errors.append(
                        f"{label} describes an interface, and no notice for code of another project names it. "
                        "Read its header and add it to packaging/licenses/embedded-notices.tsv"
                    )
                    continue
                source = html.unescape(path.read_text(encoding="utf-8", errors="replace"))
                carried = set().union(*(lines for _, lines in have))
                names = holder_lines(source) + [_norm(n) for n in source.splitlines() if "SPDX-FileCopyrightText:" in n]
                lost = [n for n in dict.fromkeys(names) if n not in carried]
                errors += [f"{label} names a holder that its notice does not carry: {n!r}" for n in lost]
                spdx_ids = " ".join(spdx_id for spdx_id, _ in have)
                m = SPDX_ID_RE.search(source)
                if m and m[1] not in spdx_ids.split():
                    errors.append(f"{label} is under {m[1]}, and its notice under {spdx_ids}")
                elif not m and re.search(r"(?i)general\s+public\s+licen[sc]e", source) and "GPL" not in spdx_ids:
                    errors.append(f"{label} names a General Public License, and its notice is under {spdx_ids}")
    return errors


def _checkout_root(crate_dir: Path, source: str) -> Path:
    """The top of the git checkout a crate is in; the crate itself for any other source."""
    if source.startswith("git+"):
        for parent in (crate_dir, *crate_dir.parents):
            if (parent / ".cargo-ok").exists() or (parent / ".git").exists():
                return parent
    return crate_dir


def found_in_source(crate_dir: Path, source: str) -> dict[str, list[str]]:
    """`{file: holders}` of a crate's licence and notice files."""
    root = _checkout_root(crate_dir, source)
    result: dict[str, list[str]] = {}
    for path in notice_files(crate_dir, root):
        text = path.read_text(encoding="utf-8", errors="replace")
        names = holder_lines(text)
        if not names and NAME_LIST_RE.match(path.name):
            names = listed_names(text)
        if names:
            result[str(path.relative_to(root))] = list(dict.fromkeys(names))
    return result


def _tsv_keys(path: Path, mode: str | None = None) -> set[tuple[str, str]]:
    keys = set()
    for raw in path.read_text(encoding="utf-8").splitlines():
        if raw.strip() and not raw.startswith("#"):
            parts = [p.strip() for p in raw.split("\t")]
            if mode is None or parts[5] == mode:
                keys.add((parts[0], parts[1]))
    return keys


def sweep(
    text: str,
    packages: dict[tuple[str, str], list[tuple[Path, str]]],
    audited: set[tuple[str, str]],
    prepended: set[tuple[str, str]],
) -> tuple[list[str], list[str]]:
    """Return `(errors, report)`; the report has one line for each crate that was looked at."""
    bodies: dict[tuple[str, str], list[str]] = {}
    for part in text.split(SECTION_SEP)[1:]:
        section = parse_section(part)
        if section is not None:
            for crate, version, _ in section.crates():
                bodies.setdefault((crate, version), []).append(section.body)

    errors: list[str] = []
    report: list[str] = []
    for key, texts in sorted(bodies.items()):
        label = " ".join(key)
        named = any(holder_lines(t) for t in texts)
        if named and key not in prepended:
            continue
        if key not in packages:
            errors.append(f"{label}: not in cargo metadata, so its source cannot be read")
            continue
        found: dict[str, list[str]] = {}
        for crate_dir, source in packages[key]:
            found.update(found_in_source(crate_dir, source))
        carried = {_norm(line) for t in texts for line in t.splitlines()}
        missing = {f: [n for n in names if n not in carried] for f, names in found.items()}
        for file, names in missing.items():
            if names:
                errors.append(
                    f"{label}: {file} names a holder that the notices do not carry: {names[0]!r}. "
                    "Vendor the file in packaging/licenses/vendored-notices.tsv (mode prepend)"
                )
        if found and key in audited:
            errors.append(
                f"{label}: packaging/licenses/no-upstream-copyright.tsv lists it, but "
                f"{', '.join(found)} names a holder"
            )
        if not found and not named and key not in audited | prepended:
            errors.append(
                f"{label}: no holder in its licence text or in any licence or notice file. Check it "
                "and record it in packaging/licenses/no-upstream-copyright.tsv"
            )
        report.append(f"{label}: " + ("; ".join(found) if found else "no holder in any file"))
    return errors, report


def load_packages(path: Path) -> dict[tuple[str, str], list[tuple[Path, str]]]:
    packages: dict[tuple[str, str], list[tuple[Path, str]]] = {}
    raw = sys.stdin.read() if str(path) == "-" else path.read_text(encoding="utf-8")
    for package in json.loads(raw)["packages"]:
        packages.setdefault((package["name"], package["version"]), []).append(
            (Path(package["manifest_path"]).parent, package["source"] or "")
        )
    return packages


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description="Find holders in files cargo-about did not take.")
    parser.add_argument("--metadata", type=Path, required=True, metavar="JSON", help="- for stdin")
    parser.add_argument("--audited", type=Path, required=True)
    parser.add_argument("--vendored", type=Path, required=True)
    parser.add_argument("--report", action="store_true", help="print what was found for each crate")
    parser.add_argument("--root", default=ROOT_CRATE, metavar="CRATE", help="default: %(default)s")
    parser.add_argument("notices_file", type=Path)
    args = parser.parse_args(argv)
    try:
        text = args.notices_file.read_bytes().decode("utf-8")
        unreadable = check_crate_list(text, args.root)
        if unreadable:
            raise ValueError("\n       ".join(unreadable))
        packages = load_packages(args.metadata)
        errors, report = sweep(
            text, packages, _tsv_keys(args.audited), _tsv_keys(args.vendored, "prepend")
        )
        errors = list(dict.fromkeys(errors + description_errors(text, packages)))
    except (OSError, ValueError) as exc:
        print(f"ERROR: {exc}", file=sys.stderr)
        return 1
    if args.report:
        print("\n".join(report))
    for err in errors:
        print(f"ERROR: {err}", file=sys.stderr)
    return 1 if errors else 0


if __name__ == "__main__":
    raise SystemExit(main())
