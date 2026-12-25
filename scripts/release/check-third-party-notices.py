#!/usr/bin/env python3
"""Post-process and check generated THIRD-PARTY-NOTICES.txt (#171, #174).

Usage:
  scripts/release/check-third-party-notices.py <notices-file>
  scripts/release/check-third-party-notices.py \
      [--vendor-manifest <vendored-tsv>] \
      [--strip-audited <no-notice-tsv>] \
      <notices-file>

Default mode inspects <notices-file> and exits non-zero if any licence section contains a
placeholder emitted by cargo-about's generic SPDX fallback (e.g. `<year>`, `<copyright holders>`,
`<owner>`, `<organization>`, `<program>`, `<name of author>`, `<yyyy>`, `<name of copyright owner>`,
`Copyright (C) YEAR by AUTHOR EMAIL`, or bracketed/braced `[yyyy]`/`{yyyy}`/
`[name of copyright owner]`/`{name of copyright owner}` outside Apache-2.0's standard appendix).
Each error names the offending crates. It also fails when a notice that cargo-about cannot collect is
missing (`embedded_notices.py`: Zed's, and code of other projects inside a crate), and when a crate
whose own licence text names nobody is listed without its authors (`AUTHORS_ONLY_CRATES`).

Post-process mode (`--vendor-manifest` and/or `--strip-audited`):
- `--vendor-manifest <tsv>` applies vendored upstream licence texts by exact
  `(crate, version, spdx_id)`, verifying each vendored file's SHA-256 checksum on disk so release
  notice generation needs zero network access and handles multiple locked versions of the same
  crate independently.
- `--strip-audited <tsv>` handles crates audited to ship no upstream copyright notice at all,
  matched by exact `(crate, version, spdx_id)`: it removes the generic SPDX copyright placeholder
  line without inventing a copyright notice and inserts one clearly labelled line carrying the
  authors from that version's Cargo.toml. For `AUTHORS_ONLY_CRATES`, whose own licence text has no
  copyright line, the labelled line goes above that text. The other rows for such crates only record
  that they were checked (`notice_sweep.py` reads them).
- Any vendored or no-notice TSV row that matches no locked crate in <notices-file> produces a
  warning on stderr without failing.
"""
from __future__ import annotations

import argparse
import hashlib
import re
import sys
from dataclasses import dataclass, replace
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import embedded_notices  # noqa: E402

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
    re.compile(r"\{yyyy\}", re.IGNORECASE),
    re.compile(r"\{name of copyright owner\}", re.IGNORECASE),
    re.compile(r"\[year\]", re.IGNORECASE),
    re.compile(r"\[fullname\]", re.IGNORECASE),
    re.compile(r"\bCopyright\s+\(C\)\s+YEAR\s+by\s+AUTHOR\s+EMAIL\b", re.IGNORECASE),
    re.compile(r"\bCopyright\s+(?:\(c\)\s+)?<[^>]+>", re.IGNORECASE),
)

# Exact generic SPDX copyright placeholder lines emitted by cargo-about's fallback texts.
FALLBACK_COPYRIGHT_LINE_RE = re.compile(
    r"^\s*Copyright\s+(?:"
    r"(?:\(c\)\s+)?(?:<year>\s+<copyright holders>|<year>\s+<owner>\.?)"
    r"|\(C\)\s+YEAR\s+by\s+AUTHOR\s+EMAIL"
    r")\s*$",
    re.IGNORECASE,
)

AUTHORS_LABEL = "Authors per Cargo.toml (upstream ships no copyright notice): "
# Crates whose licence file has neither a copyright line nor a placeholder, so nothing else here would
# notice that their authors are gone (#63).
AUTHORS_ONLY_CRATES = frozenset({"wasm_thread"})

HEADER_RE = re.compile(r"^(?P<name>.+?)\s+\((?P<id>[^()]+)\)\s*$")
USED_BY_RE = re.compile(r"^  - (?P<crate>\S+)\s+(?P<version>\S+)(?:\s+<[^>]+>)?\s*$")


@dataclass(frozen=True)
class VendoredNotice:
    text: str
    mode: str  # "replace" or "prepend"
    rel_path: str
    sha256: str
    source: str


def load_vendored_tsv(path: Path) -> dict[tuple[str, str, str], VendoredNotice]:
    """Load and SHA-256-verify vendored upstream notices from `vendored-notices.tsv`."""
    entries: dict[tuple[str, str, str], VendoredNotice] = {}
    base_dir = path.parent
    for lineno, raw in enumerate(path.read_text(encoding="utf-8").splitlines(), 1):
        line = raw.strip()
        if not line or line.startswith("#"):
            continue
        parts = raw.split("\t")
        if len(parts) < 6:
            raise ValueError(f"{path}:{lineno}: expected at least 6 tab-separated columns")
        crate = parts[0].strip()
        version = parts[1].strip()
        spdx_id = parts[2].strip()
        rel_path = parts[3].strip()
        expected_sha = parts[4].strip().lower()
        mode = parts[5].strip()
        source = parts[6].strip() if len(parts) > 6 else ""

        if mode not in ("replace", "prepend"):
            raise ValueError(f"{path}:{lineno}: invalid mode {mode!r} (expected 'replace' or 'prepend')")

        vendor_file = base_dir / rel_path
        if not vendor_file.is_file():
            raise ValueError(f"{path}:{lineno}: missing vendored licence file {vendor_file}")
        raw_bytes = vendor_file.read_bytes()
        actual_sha = hashlib.sha256(raw_bytes).hexdigest()
        if actual_sha != expected_sha:
            raise ValueError(
                f"{path}:{lineno}: SHA-256 mismatch for {rel_path}: "
                f"expected {expected_sha}, got {actual_sha}"
            )
        key = (crate, version, spdx_id)
        if key in entries and entries[key].mode == "replace" and mode == "prepend":
            # A second file of the same crate, above its licence text: its AUTHORS, for example.
            above = raw_bytes.decode("utf-8").rstrip("\n")
            entries[key] = replace(entries[key], text=f"{above}\n\n{entries[key].text}")
            continue
        if key in entries:
            raise ValueError(f"{path}:{lineno}: duplicate entry for {key}")
        entries[key] = VendoredNotice(
            text=raw_bytes.decode("utf-8"),
            mode=mode,
            rel_path=rel_path,
            sha256=actual_sha,
            source=source,
        )
    return entries


def load_audited_tsv(path: Path) -> dict[tuple[str, str, str], str]:
    """Load `(crate, version, spdx_id) -> authors` from `no-upstream-copyright.tsv`."""
    audited: dict[tuple[str, str, str], str] = {}
    for lineno, raw in enumerate(path.read_text(encoding="utf-8").splitlines(), 1):
        line = raw.strip()
        if not line or line.startswith("#"):
            continue
        parts = raw.split("\t")
        if len(parts) < 4:
            raise ValueError(f"{path}:{lineno}: expected at least 4 tab-separated columns")
        crate = parts[0].strip()
        version = parts[1].strip()
        spdx_id = parts[2].strip()
        authors = parts[3].strip()
        if not authors:
            raise ValueError(f"{path}:{lineno}: missing Cargo.toml authors for {crate} {version}")
        key = (crate, version, spdx_id)
        if key in audited:
            raise ValueError(f"{path}:{lineno}: duplicate entry for {key}")
        audited[key] = authors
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
    if section.endswith("\n") and not body.endswith("\n"):
        body += "\n"
    return header, spdx_id, used_by_lines, crates, body


def replace_fallback_placeholder_line(body: str, replacement: str | None) -> tuple[str, bool]:
    """Strip or replace generic SPDX copyright placeholder line(s) in a fallback licence body."""
    lines = body.splitlines()
    out: list[str] = []
    found = False
    skip_next_blank = False
    for line in lines:
        if FALLBACK_COPYRIGHT_LINE_RE.match(line):
            found = True
            if replacement is not None:
                out.append(replacement)
            else:
                skip_next_blank = True
            continue
        if skip_next_blank and line.strip() == "":
            skip_next_blank = False
            continue
        skip_next_blank = False
        out.append(line)
    result = "\n".join(out)
    if body.endswith("\n") and not result.endswith("\n"):
        result += "\n"
    return result, found


def strip_fallback_placeholder_line(body: str) -> tuple[str, bool]:
    """Remove generic SPDX copyright placeholder line(s) from a fallback licence body."""
    return replace_fallback_placeholder_line(body, None)


def has_copyright_line(body: str) -> bool:
    return any(embedded_notices.COPYRIGHT_RE.match(line) for line in body.splitlines())


def _normalize_section_body(text: str) -> str:
    return text.rstrip("\n") + "\n"


def apply_post_process(
    text: str,
    *,
    vendored: dict[tuple[str, str, str], VendoredNotice] | None = None,
    audited: dict[tuple[str, str, str], str] | None = None,
) -> tuple[str, list[str]]:
    """Apply per-`(crate, version, spdx_id)` vendored notices and audited no-notice labels.

    Returns `(updated_text, warnings)` where `warnings` lists any vendored or audited TSV row that
    matched no locked crate in `text`. Untouched sections are preserved byte-for-byte.
    """
    vendored_map = vendored or {}
    audited_map = audited or {}
    matched_vendored: set[tuple[str, str, str]] = set()
    matched_audited: set[tuple[str, str, str]] = set()
    seen: dict[str, set[str]] = {}

    parts = text.split(SECTION_SEP)
    if len(parts) <= 1:
        warnings = _collect_unmatched_warnings(
            vendored_map, matched_vendored, audited_map, matched_audited, seen
        )
        return text, warnings

    new_parts = [parts[0]]
    for section in parts[1:]:
        header, spdx_id, used_by_lines, crates, body = parse_section(section)
        if len(crates) != len(used_by_lines):
            unparsed = [line for line in used_by_lines if not USED_BY_RE.match(line)]
            raise ValueError(
                f"section {header!r}: {len(unparsed)} 'Used by' line(s) not understood, "
                f"so their crates would drop out of the notices: {unparsed}"
            )
        for name, ver, _ in crates:
            seen.setdefault(name, set()).add(ver)
        if not crates or header.startswith("Photon ("):
            new_parts.append(section)
            continue

        stripped_body, had_placeholder_line = replace_fallback_placeholder_line(body, None)

        untouched_lines: list[str] = []
        grouped_bodies: dict[str, list[str]] = {}
        section_modified = False

        for name, ver, raw_line in crates:
            key = (name, ver, spdx_id)
            if key in vendored_map:
                entry = vendored_map[key]
                matched_vendored.add(key)
                if entry.mode == "replace":
                    new_body = _normalize_section_body(entry.text)
                else:
                    # Header-only upstream notice: prepend verbatim notice above the SPDX
                    # licence text (with its placeholder copyright line stripped).
                    spdx_rest = stripped_body if had_placeholder_line else body
                    new_body = _normalize_section_body(
                        entry.text.rstrip("\n") + "\n\n" + spdx_rest.lstrip("\n")
                    )
                grouped_bodies.setdefault(new_body, []).append(raw_line)
                section_modified = True
            elif key in audited_map and (
                had_placeholder_line
                or (name in AUTHORS_ONLY_CRATES and not has_copyright_line(body))
            ):
                matched_audited.add(key)
                label_line = f"{AUTHORS_LABEL}{audited_map[key]}"
                if had_placeholder_line:
                    labeled_body, _ = replace_fallback_placeholder_line(body, label_line)
                else:
                    labeled_body = f"{label_line}\n\n" + body.lstrip("\n")
                grouped_bodies.setdefault(_normalize_section_body(labeled_body), []).append(raw_line)
                section_modified = True
            else:
                untouched_lines.append(raw_line)

        if not section_modified:
            new_parts.append(section)
            continue

        if untouched_lines:
            new_parts.append(
                f"{header}\n\nUsed by:\n" + "\n".join(untouched_lines) + "\n\n" + body
            )
        for new_body, raw_lines in grouped_bodies.items():
            new_parts.append(
                f"{header}\n\nUsed by:\n" + "\n".join(raw_lines) + "\n\n" + new_body
            )

    warnings = _collect_unmatched_warnings(
        vendored_map, matched_vendored, audited_map, matched_audited, seen
    )
    return SECTION_SEP.join(new_parts), warnings


def _collect_unmatched_warnings(
    vendored_map: dict[tuple[str, str, str], VendoredNotice],
    matched_vendored: set[tuple[str, str, str]],
    audited_map: dict[tuple[str, str, str], str],
    matched_audited: set[tuple[str, str, str]],
    seen: dict[str, set[str]],
) -> list[str]:
    """Warn about a row whose crate is in this output at another version: a bumped crate.

    A row whose crate is not in this output at all belongs to the other graph (native-only or
    browser-only) and is not reported, so the warning that matters is not buried.
    """
    warnings: list[str] = []
    for crate, ver, spdx_id in sorted(vendored_map.keys() - matched_vendored):
        if crate in seen and ver not in seen[crate]:
            warnings.append(
                f"WARNING: vendored notice row ({crate} {ver}, {spdx_id}) matched no locked crate; "
                f"this output has {crate} {', '.join(sorted(seen[crate]))}"
            )
    for crate, ver, spdx_id in sorted(audited_map.keys() - matched_audited):
        if crate in seen and ver not in seen[crate]:
            warnings.append(
                f"WARNING: no-upstream-copyright row ({crate} {ver}, {spdx_id}) matched no locked "
                f"crate; this output has {crate} {', '.join(sorted(seen[crate]))}"
            )
    return warnings


def strip_audited_placeholders(
    text: str, audited: dict[tuple[str, str, str], str]
) -> tuple[str, list[str]]:
    """Strip placeholder lines and insert Cargo.toml authors for audited no-notice crates."""
    return apply_post_process(text, audited=audited)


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


def find_missing_authors(text: str) -> list[str]:
    """Return one error for each `AUTHORS_ONLY_CRATES` crate listed without copyright or authors."""
    errors: list[str] = []
    for section in text.split(SECTION_SEP)[1:]:
        _, _, _, crates, body = parse_section(section)
        if AUTHORS_LABEL in body or has_copyright_line(body):
            continue
        errors.extend(
            f"{name} {ver} is listed without its authors; record them from its Cargo.toml in "
            "packaging/licenses/no-upstream-copyright.tsv"
            for name, ver, _ in crates
            if name in AUTHORS_ONLY_CRATES
        )
    return errors


def check_file(path: Path) -> tuple[int, list[str]]:
    text = path.read_text(encoding="utf-8")
    findings = find_placeholders(text)
    errors = [
        f"ERROR: {err}" for err in embedded_notices.find_missing(text) + find_missing_authors(text)
    ]
    if not findings:
        return (1 if errors else 0), errors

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
        "with licence template placeholders; add local `[[<crate>.clarify.files]]` in "
        "packaging/licenses/about.toml, vendor the upstream licence file in "
        "packaging/licenses/vendored-notices.tsv, or (if upstream ships no copyright notice at all) "
        "record the locked version and Cargo.toml authors in "
        "packaging/licenses/no-upstream-copyright.tsv."
    )
    return 1, errors


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--vendor-manifest",
        type=Path,
        default=None,
        help="Substitute per-(crate, version) vendored upstream licence texts from TSV",
    )
    parser.add_argument(
        "--strip-audited",
        type=Path,
        default=None,
        help="Replace SPDX placeholder lines with Cargo.toml authors for audited no-notice crates",
    )
    parser.add_argument("notices", type=Path, help="Path to generated THIRD-PARTY-NOTICES.txt")
    args = parser.parse_args(argv)

    if args.vendor_manifest is not None or args.strip_audited is not None:
        vendored = load_vendored_tsv(args.vendor_manifest) if args.vendor_manifest is not None else None
        audited = load_audited_tsv(args.strip_audited) if args.strip_audited is not None else None
        with args.notices.open("r", encoding="utf-8", newline="") as fh:
            original = fh.read()
        updated, warnings = apply_post_process(original, vendored=vendored, audited=audited)
        with args.notices.open("w", encoding="utf-8", newline="") as fh:
            fh.write(updated)
        for warn in warnings:
            print(warn, file=sys.stderr)
        return 0

    code, errors = check_file(args.notices)
    for err in errors:
        print(err, file=sys.stderr)
    return code


if __name__ == "__main__":
    raise SystemExit(main())
