#!/usr/bin/env python3
"""The Rust standard library inside what Photon ships: which one it is, and whether the notices are for it.

    rustc -vV | scripts/release/rust_std.py named
    scripts/release/rust_std.py check <binary> <notices file>

The compiler links its standard library, and the crates inside that, into every program and library. Their
notices are the `rust-std` rows of packaging/licenses/embedded-notices.tsv, for exact versions of Rust: one
record for every output. docs/licenses/rust-standard-library.md says what to do for a new version.

`named` reads what `rustc -vV` prints and writes the line that a notices file has on it. It fails when there
are no rows for that version, or when they are for another commit.

`check` compares a built binary with its notices. The strings of a binary (panic messages keep the paths of
the sources) name the compiler's commit and crates inside the standard library. It fails when the notices are
for another commit, lack one of those crates or a part of the record, and when the binary names none. The
WebAssembly module of /play names no commit, because its standard library is built from source.

Python's standard library only, no network access.
"""
from __future__ import annotations

import re
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from embedded_notices import Row, load_rows  # noqa: E402

REPO_ROOT = Path(__file__).resolve().parents[2]
TABLE = REPO_ROOT / "packaging" / "licenses" / "embedded-notices.tsv"
HOW_TO = "docs/licenses/rust-standard-library.md"

# The end of a path to a crate: "<crate>-<version>/".
CRATE = rb"([A-Za-z0-9_-]+?)-(\d+\.\d+\.\d+(?:[-+][0-9A-Za-z.+-]+)?)/"
# What the strings of a binary name: "/rustc/<commit>/library/..."; for a crate inside the standard library
# "/cargo/registry/<hash>/<crate>-<version>/", as Rust's own builds have it, or "/rust/deps/..." or, from
# Homebrew, "/cargo/deps/...". A crate of the binary's own is in "registry/src/<index>/", which is none of these.
RUSTC_RE = re.compile(rb"/rustc/([0-9a-f]{40})/")
STD_CRATE_RE = re.compile(rb"/(?:(?:cargo|rust)/deps|cargo/registry/[0-9a-f]{16})/" + CRATE)
# How a notices file names them.
LISTED_RUST_RE = re.compile(r"^Rust standard library: (\S+) \(commit ([0-9a-f]{40})\)$", re.M)
LISTED_CRATE_RE = re.compile(r"^  \* rust-std \S+: the crate (\S+) (\S+), inside the Rust standard library$", re.M)
SOURCE_RE = re.compile(r"https://github\.com/rust-lang/rust@([0-9a-f]{40}):")


def named(version: str, commit: str) -> str:
    return f"Rust standard library: {version} (commit {commit})"


def commit_of(version: str, rows: list[Row]) -> str:
    """The commit that the rows for `version` were compared with; raises when there is not exactly one."""
    sources = [SOURCE_RE.match(r.source) for r in rows if (r.crate, r.version) == ("rust-std", version)]
    commits = {m[1] for m in sources if m}
    if not commits:
        raise ValueError(f"there are no notices for the standard library of Rust {version}: see {HOW_TO}")
    if len(commits) > 1:
        raise ValueError(f"the rows for Rust {version} name several commits: {', '.join(sorted(commits))}")
    return commits.pop()


def compiler(verbose: str, rows: list[Row]) -> str:
    """The line for the compiler that printed `verbose`; raises when the record is not for it."""
    fields = dict(line.split(": ", 1) for line in verbose.splitlines() if ": " in line)
    version, commit = fields.get("release", "").strip(), fields.get("commit-hash", "").strip()
    if not version or not commit:
        raise ValueError(f"this is not what rustc -vV prints: {verbose!r}")
    known = commit_of(version, rows)
    if commit != known:
        raise ValueError(
            f"the notices for Rust {version} are for commit {known}, and this compiler is from {commit}: see {HOW_TO}"
        )
    return named(version, commit)


def inside(binary: bytes) -> set[tuple[str, str]]:
    """`(crate, version)` of each crate of the standard library that `binary` names."""
    return {(c.decode(), v.decode()) for c, v in STD_CRATE_RE.findall(binary)}


def problems(binary: bytes, notices: str, rows: list[Row]) -> tuple[list[str], str]:
    """What the notices lack of the standard library in `binary`, and a line that says what was compared."""
    commits = {c.decode() for c in RUSTC_RE.findall(binary)}
    crates = inside(binary)
    listed = set(LISTED_RUST_RE.findall(notices))
    listed_commits = {commit for _, commit in listed}
    found = []
    if not commits:
        found.append("the binary names no Rust compiler, so the notices cannot be compared with it")
    elif commits != listed_commits:
        found.append(
            f"the binary has the standard library of Rust commit {', '.join(sorted(commits))}, and the notices"
            f" are for {', '.join(sorted(listed_commits)) or 'none'}"
        )
    if not crates:
        # It has the backtrace code at least. More likely the paths have a new form.
        found.append("the binary names no crate inside its standard library, so those cannot be compared")
    for crate, version in sorted(crates - set(LISTED_CRATE_RE.findall(notices))):
        found.append(f"the binary has {crate} {version} in its Rust standard library, which the notices lack")
    for version, _ in sorted(listed):
        for row in (r for r in rows if (r.crate, r.version) == ("rust-std", version)):
            if row.covers not in notices or row.text not in notices:
                found.append(f"the notice for this part of the standard library is not there in full: {row.covers}")
    names = ", ".join(f"{crate} {version}" for crate, version in sorted(crates))
    return found, f"Rust commit {', '.join(sorted(commits)) or 'unknown'}; inside its standard library: {names or 'none'}"


def main(argv: list[str]) -> int:
    try:
        if argv == ["named"]:
            print(compiler(sys.stdin.read(), load_rows(TABLE)))
            return 0
        if len(argv) == 3 and argv[0] == "check":
            binary, notices = Path(argv[1]), Path(argv[2])
            found, compared = problems(binary.read_bytes(), notices.read_bytes().decode("utf-8"), load_rows(TABLE))
            print(f"    {binary.name}: {compared}")
            for problem in found:
                print(f"ERROR: {notices.name}: {problem}", file=sys.stderr)
            if not found:
                print(f"==> {notices.name} is for the standard library in {binary.name}")
            return 1 if found else 0
    except (OSError, ValueError) as error:
        print(f"ERROR: {error}", file=sys.stderr)
        return 1
    print(__doc__, file=sys.stderr)
    return 2


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
