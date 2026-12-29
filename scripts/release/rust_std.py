#!/usr/bin/env python3
"""The Rust standard library inside what Photon ships: which one it is, and whether the notices are for it.

    rustc -vV | scripts/release/rust_std.py named [rust-std-wasm32]
    scripts/release/rust_std.py cargo <directory>
    scripts/release/rust_std.py check <binary> <notices file>

The compiler links its standard library, and the crates inside that, into every program and library. Their
notices are the `rust-std` rows of packaging/licenses/embedded-notices.tsv, for exact versions of Rust: one
record for every output. docs/licenses/rust-standard-library.md says what to do for a new version.

`named` reads what `rustc -vV` prints and writes the line that a notices file has on it. It fails when there
are no rows for that version, or when they are for another commit. With the name of more rows, it asks the
same of those.

`cargo` fails when a cargo that runs in the directory would not take the compiler of its toolchain, because
RUSTC, CARGO_BUILD_RUSTC or `build.rustc` in one of its config files names another. RUSTC_WRAPPER and its
kind are fine: a cache such as sccache runs the same compiler. Not read: files that a config includes.

`check` compares a built binary with its notices. The strings of a binary (panic messages keep the paths of
the sources) name the compiler's commit and crates inside the standard library. It fails when the notices are
for another commit, lack one of those crates or a part of the record, when the binary names none, and on a
path to a crate in a form that this does not know. The WebAssembly module of /play names no commit, because
its standard library is built from source.

Python's standard library only, no network access.
"""
from __future__ import annotations

import os
import re
import sys
from pathlib import Path
from typing import Mapping

sys.path.insert(0, str(Path(__file__).resolve().parent))
from embedded_notices import Row, load_rows  # noqa: E402

REPO_ROOT = Path(__file__).resolve().parents[2]
TABLE = REPO_ROOT / "packaging" / "licenses" / "embedded-notices.tsv"
HOW_TO = "docs/licenses/rust-standard-library.md"

# The end of a path to a crate: "<crate>-<version>/".
CRATE = rb"([A-Za-z0-9_-]+?)-(\d+\.\d+\.\d+(?:[-+][0-9A-Za-z.+-]+)?)/"
# What the strings of a binary name: "/rustc/<commit>/library/..."; for a crate inside the standard library
# "/cargo/registry/<hash>/<crate>-<version>/", as Rust's own builds have it, or "/rust/deps/..." or, from
# Homebrew, "/cargo/deps/..."; and "registry/src/<index>/<crate>-<version>/" for a crate of the binary's own.
RUSTC_RE = re.compile(rb"/rustc/([0-9a-f]{40})/")
STD_CRATE_RE = re.compile(rb"/(?:(?:cargo|rust)/deps|cargo/registry/[0-9a-f]{16})/" + CRATE)
OWN_CRATE_RE = re.compile(rb"registry/src/[A-Za-z0-9._-]+/" + CRATE)
# To find the forms that the lines above do not know: any folder named like a crate with a version, when it
# directly holds a crate's source, or is below a folder of crates. A source tree in such a folder is no crate:
# photon-0.6.10/core/src/lib.rs, gstreamer-1.28.10/subprojects/gst-plugins-rs/net/rtp/src/lib.rs.
ANY_CRATE_RE = re.compile(rb"(?<=/)" + CRATE)
SOURCE_BELOW_RE = re.compile(rb"src/|build\.rs")
CRATES_ABOVE_RE = re.compile(rb"/(?:vendor|deps|registry(?:/[^/\0]+){0,2})/$")
# How a notices file names them.
LISTED_RUST_RE = re.compile(r"^Rust standard library: (\S+) \(commit ([0-9a-f]{40})\)$", re.M)
LISTED_CRATE_RE = re.compile(r"^  \* rust-std \S+: the crate (\S+) (\S+), inside the Rust standard library$", re.M)
SOURCE_RE = re.compile(r"https://github\.com/rust-lang/rust@([0-9a-f]{40}):")


def named(version: str, commit: str) -> str:
    return f"Rust standard library: {version} (commit {commit})"


def commit_of(version: str, rows: list[Row], name: str = "rust-std") -> str:
    """The commit that the rows for `version` were compared with; raises when there is not exactly one."""
    sources = [SOURCE_RE.match(r.source) for r in rows if (r.crate, r.version) == (name, version)]
    commits = {m[1] for m in sources if m}
    if not commits:
        raise ValueError(
            f"there are no notices for the standard library of Rust {version} ({name} rows): see {HOW_TO}"
        )
    if len(commits) > 1:
        raise ValueError(f"the {name} rows for Rust {version} name several commits: {', '.join(sorted(commits))}")
    return commits.pop()


def linked(binary: bytes, rows: list[Row]) -> tuple[str, str]:
    """`(version, commit)` of the Rust whose standard library is in `binary`; raises when it does not name
    exactly one, or when there are no rows for that one."""
    commits = sorted({c.decode() for c in RUSTC_RE.findall(binary)})
    if len(commits) != 1:
        raise ValueError(f"the binary names {len(commits)} Rust compilers, not one: {', '.join(commits) or 'none'}")
    sources = [(r.version, SOURCE_RE.match(r.source)) for r in rows if r.crate == "rust-std"]
    versions = sorted({version for version, m in sources if m and m[1] == commits[0]})
    if len(versions) != 1:
        raise ValueError(
            f"there are no notices for the standard library of Rust commit {commits[0]} (rust-std rows): see {HOW_TO}"
        )
    return versions[0], commits[0]


def compiler(verbose: str, rows: list[Row], names: list[str]) -> str:
    """The line for the compiler that printed `verbose`; raises when the rows in `names` are not for it."""
    fields = dict(line.split(": ", 1) for line in verbose.splitlines() if ": " in line)
    version, commit = fields.get("release", "").strip(), fields.get("commit-hash", "").strip()
    if not version or not commit:
        raise ValueError(f"this is not what rustc -vV prints: {verbose!r}")
    for name in names:
        known = commit_of(version, rows, name)
        if commit != known:
            raise ValueError(
                f"the {name} rows for Rust {version} are for commit {known}, and this compiler is from {commit}:"
                f" see {HOW_TO}"
            )
    return named(version, commit)


def names_rustc(config: str) -> bool:
    """Whether a cargo config file sets `build.rustc`, in any of the ways to write that."""
    table = ""
    for line in config.splitlines():
        header = re.match(r"\s*\[([^\[\]]+)\]", line)
        key = re.match(r"\s*([\w.\"' -]+?)\s*=(.*)", line)
        if header:
            table = re.sub(r"[\"'\s]", "", header[1])
        elif key:
            name = ".".join(filter(None, (table, re.sub(r"[\"'\s]", "", key[1]))))
            if name == "build.rustc" or (name == "build" and re.search(r"[{,]\s*([\"']?)rustc\1\s*=", key[2])):
                return True
    return False


def other_compiler(env: Mapping[str, str], directory: Path) -> str | None:
    """What makes a cargo in `directory` take another compiler than its toolchain's, or None."""
    for name in ("RUSTC", "CARGO_BUILD_RUSTC"):
        if name in env:
            return f"{name} is set"
    directory = directory.resolve()
    places = [parent / ".cargo" for parent in (directory, *directory.parents)]
    places.append(Path(env.get("CARGO_HOME") or Path.home() / ".cargo"))
    for file in (place / name for place in places for name in ("config.toml", "config")):
        if file.is_file() and names_rustc(file.read_text(encoding="utf-8")):
            return f"{file} sets build.rustc"
    return None


def inside(binary: bytes) -> set[tuple[str, str]]:
    """`(crate, version)` of each crate of the standard library that `binary` names."""
    return {(c.decode(), v.decode()) for c, v in STD_CRATE_RE.findall(binary)}


def unknown_paths(binary: bytes) -> list[str]:
    """The paths to a crate that are in none of the known forms."""
    known = {m.end() for form in (STD_CRATE_RE, OWN_CRATE_RE) for m in form.finditer(binary)}
    found = set()
    for match in ANY_CRATE_RE.finditer(binary):
        above = binary[max(0, match.start() - 200) : match.start()]
        if match.end() not in known and (
            SOURCE_BELOW_RE.match(binary, match.end()) or CRATES_ABOVE_RE.search(above)
        ):
            found.add(path_at(binary, match))
    return sorted(found)


def path_at(binary: bytes, match: re.Match[bytes]) -> str:
    """The string around `match`, as far as it says where that is."""
    before = re.search(rb"[!-~]*$", binary[max(0, match.start() - 60) : match.start()])[0]
    after = re.match(rb"[!-~]*", binary[match.end() : match.end() + 60])[0]
    return (before + match[0] + after).decode()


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
    for path in unknown_paths(binary):
        found.append(
            f"the binary has a path to a crate in a form that this check does not know: {path}\n"
            "       If that is where the source of the build itself was: build in a folder without a version in its"
            " name, and not below one called vendor, deps or registry. Else add the form to rust_std.py."
        )
    for version, commit in sorted(listed):
        try:
            known = commit_of(version, rows)
        except ValueError as error:
            found.append(str(error))
            continue
        if commit != known:
            found.append(f"Rust {version} is commit {known} in the record, and {commit} in the notices")
        for row in (r for r in rows if (r.crate, r.version) == ("rust-std", version)):
            if row.covers not in notices or row.text not in notices:
                found.append(f"the notice for this part of the standard library is not there in full: {row.covers}")
    names = ", ".join(f"{crate} {version}" for crate, version in sorted(crates))
    return found, f"Rust commit {', '.join(sorted(commits)) or 'unknown'}; inside its standard library: {names or 'none'}"


def main(argv: list[str]) -> int:
    try:
        if argv and argv[0] == "named":
            print(compiler(sys.stdin.read(), load_rows(TABLE), ["rust-std", *argv[1:]]))
            return 0
        if len(argv) == 2 and argv[0] == "cargo":
            if other := other_compiler(os.environ, Path(argv[1])):
                print(f"ERROR: {other}: cargo takes that compiler, and not the toolchain's", file=sys.stderr)
            return 1 if other else 0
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
