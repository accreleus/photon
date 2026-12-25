#!/usr/bin/env python3
"""Check vendored crates under third_party/ against their PHOTON.md and licence files (#63).

A vendored crate is a directory `third_party/<crate>/` with a `Cargo.toml`. This script fails when:

  a. a vendored crate has no non-empty `PHOTON.md`, or no non-empty licence file at its root
     (`LICENSE`, `LICENSE-*`, `LICENSE.*`, and the same with `LICENCE` and `COPYING`);
  b. a file of a crate changed since the base and the crate's `PHOTON.md` did not;
  c. a file of a crate changed since the base and the crate's `PHOTON.md` does not name it. An edit
     to `PHOTON.md` alone is not a record of the file.

Only files changed since the base are judged, committed or not (staged, unstaged, untracked), never
the whole tree. The check cannot tell whether the text about a named file describes this change:
that is for the reviewer.

A file is named by its path in the crate (`src/window.rs`), by its path in the repository, or by the
end of its path when only one file of the crate ends so (`window.rs`). `src/{events,window}.rs`
names both files. Another crate's or upstream's longer path names nothing here.

  - A deleted file must be named too: a file upstream has and Photon does not is part of the delta.
  - A renamed file is a deletion and an addition, so both paths must be named.
  - A crate that is not in the base needs its record and licence (rule a), not every file's name.
  - A crate removed whole needs nothing: its record goes with it. One that loses its `Cargo.toml`
    and keeps other files is still a crate here.

`third_party/patches/` is not a crate and is not checked: each patch file there is its own record
(its header says what it changes and why, and it is the change itself).

Run it by hand:

    scripts/check/check-third-party-docs.py [--base public/develop]

The base is the branch the change merges into; files are compared with the merge base. `--base`
wins, then THIRD_PARTY_BASE (CI sets it to the pull request's base branch). Without either (a
dispatched CI run, or by hand) it takes the merge base with the nearest of <remote>/develop,
<remote>/main and <remote>/integration/*, whatever the remote is called: the one with the fewest
commits in candidate..HEAD, then the first by ref name in byte order. It prints which one as a
::notice::. When one of those branches already contains HEAD, only uncommitted changes are left to
check. On a pull_request event the base is never guessed.

Exit status: 0 pass, 1 a rule is broken, 2 the check could not run (no base, missing history).
"""
from __future__ import annotations

import argparse
import os
import re
import subprocess
import sys
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[2]
BASE_REFS = ("refs/remotes/*/develop", "refs/remotes/*/main", "refs/remotes/*/integration/**")
LICENSE_NAME = re.compile(r"(license|licence|copying)([-.].*)?", re.IGNORECASE)
PATH_CHARS = r"[\w.+@/-]"
BRACES = re.compile(rf"({PATH_CHARS}*)\{{([^{{}}\s]*)\}}({PATH_CHARS}*)")


class CannotCheck(Exception):
    """The inputs or the history needed for a verdict are missing."""


def git(repo: Path, *args: str) -> subprocess.CompletedProcess[str]:
    env = {**os.environ, "GIT_NO_REPLACE_OBJECTS": "1"}
    return subprocess.run(
        ["git", "-C", str(repo), *args], capture_output=True, encoding="utf-8", errors="surrogateescape", env=env
    )


def git_out(repo: Path, *args: str) -> str:
    res = git(repo, *args)
    if res.returncode != 0:
        raise CannotCheck(f"git {' '.join(args)} failed: {res.stderr.strip()}")
    return res.stdout.strip()


def git_paths(repo: Path, *args: str) -> set[str]:
    return {path for path in git_out(repo, *args).split("\0") if path}


# The base. check-protocol-pin-history.py (#291) chooses its base the same way.


def resolve(repo: Path, rev: str) -> str:
    # A CI checkout has other branches only as origin/<name>.
    for candidate in (rev, f"origin/{rev}"):
        res = git(repo, "rev-parse", "--verify", "--quiet", "--end-of-options", f"{candidate}^{{commit}}")
        if res.returncode == 0:
            return res.stdout.strip()
    raise CannotCheck(f"revision {rev!r} is not in this clone; fetch it (CI needs fetch-depth: 0)")


def require_full_clone(repo: Path) -> None:
    if git_out(repo, "rev-parse", "--is-shallow-repository") != "false":
        raise CannotCheck("this clone is shallow; run git fetch --unshallow (CI needs fetch-depth: 0)")


def named_base(repo: Path, rev: str) -> tuple[str, str]:
    """The merge base with `rev`, and a sentence saying so."""
    require_full_clone(repo)
    res = git(repo, "merge-base", resolve(repo, rev), resolve(repo, "HEAD"))
    if res.returncode != 0:
        raise CannotCheck(f"no merge base between {rev} and HEAD; history is missing")
    base = res.stdout.strip()
    return base, f"base {base} is the merge base with {rev}, the base given"


def guess_base(repo: Path) -> tuple[str, str]:
    """The merge base with the nearest long-lived branch, and a sentence saying how it was chosen."""
    require_full_clone(repo)
    head = resolve(repo, "HEAD")
    candidates = []
    for ref in git_out(repo, "for-each-ref", "--format=%(refname)", *BASE_REFS).split():
        res = git(repo, "merge-base", ref, head)
        if res.returncode == 1:  # unrelated history
            continue
        if res.returncode != 0:
            raise CannotCheck(f"no merge base with {ref}; history is missing: {res.stderr.strip()}")
        distance = int(git_out(repo, "rev-list", "--count", f"{ref}..{head}"))
        candidates.append((distance, ref, res.stdout.strip()))
    if not candidates:
        raise CannotCheck(
            "no base given, and no develop, main or integration/* branch of any remote shares history "
            "with HEAD. Fetch them, or name the base: --base, or THIRD_PARTY_BASE"
        )
    distance, ref, base = min(candidates)
    name = ref.removeprefix("refs/remotes/")
    return base, (
        f"base {base} is the merge base with {name}, the nearest of {len(candidates)} candidate "
        f"branch(es): {distance} commit(s) in {name}..HEAD"
    )


# The crates and their records.


def has_license_file(crate_dir: Path) -> bool:
    # `is_file()` follows symlinks and returns False for broken ones.
    return any(
        LICENSE_NAME.fullmatch(entry.name) and entry.is_file() and entry.stat().st_size > 0
        for entry in crate_dir.iterdir()
    )


def record_text(crate_dir: Path) -> str:
    record = crate_dir / "PHOTON.md"
    return record.read_text(encoding="utf-8", errors="replace") if record.is_file() else ""


def named_files(record: str, crate: str, files: set[str]) -> set[str]:
    """The members of `files` (paths in the crate) that the record names."""
    names = set(re.findall(r"`([^`\n]+)`", record))  # any file name at all, spaces included
    expanded = BRACES.sub(lambda m: " ".join(m[1] + part + m[3] for part in m[2].split(",")), record)
    names.update(token.rstrip(".") for token in re.findall(rf"{PATH_CHARS}+", expanded))
    named = set()
    for name in names:
        name = name.removeprefix("./").removeprefix(f"third_party/{crate}/")
        matches = [name] if name in files else [path for path in files if path.endswith(f"/{name}")]
        if name and len(matches) == 1:
            named.update(matches)
    return named


def crates_at(repo: Path, commit: str) -> set[str]:
    paths = git_paths(repo, "ls-tree", "-r", "-z", "--name-only", commit, "--", "third_party")
    return {path.split("/")[1] for path in paths if re.fullmatch(r"third_party/[^/]+/Cargo\.toml", path)}


def in_crate(paths: set[str], crate: str) -> set[str]:
    prefix = f"third_party/{crate}/"
    return {path[len(prefix):] for path in paths if path.startswith(prefix)}


def run_check(repo: Path, base: str) -> tuple[list[str], str]:
    """Return the broken rules and a one line summary. `base` is the merge base."""
    # Without --no-renames a rename shows its new path only.
    changed = git_paths(repo, "diff", "--name-only", "--no-renames", "-z", base, "--", "third_party")
    untracked = git_paths(repo, "ls-files", "--others", "--exclude-standard", "-z", "--", "third_party")
    changed |= untracked
    present = {
        path
        for path in git_paths(repo, "ls-files", "-z", "--", "third_party") | untracked
        if os.path.lexists(repo / path)
    }

    old_crates = crates_at(repo, base)
    crates = {path.parent.name for path in (repo / "third_party").glob("*/Cargo.toml")}
    crates |= {crate for crate in old_crates if in_crate(present, crate)}

    errors = []
    judged = 0
    for crate in sorted(crates):
        crate_dir = repo / "third_party" / crate
        record = record_text(crate_dir)
        if not record.strip():
            errors.append(f"third_party/{crate}: missing non-empty PHOTON.md")
        if not has_license_file(crate_dir):
            errors.append(f"third_party/{crate}: missing non-empty LICENSE file (LICENSE / LICENSE-APACHE / LICENSE-MIT)")

        touched = in_crate(changed, crate)
        files = touched - {"PHOTON.md"}
        judged += len(files)
        if crate not in old_crates or not files:
            continue
        if "PHOTON.md" not in touched:
            errors.append(
                f"third_party/{crate}: changed without updating third_party/{crate}/PHOTON.md "
                f"in the same diff ({', '.join(sorted(files))})"
            )
        unnamed = files - named_files(record, crate, in_crate(present, crate) | touched)
        if unnamed:
            errors.append(
                f"third_party/{crate}/PHOTON.md does not name {len(unnamed)} changed file(s): "
                f"{', '.join(sorted(unnamed))}. Say there what changed in each and why, with its path in the crate"
            )
    return errors, f"{len(crates)} crate(s), {judged} changed file(s) since {base[:12]}"


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--base", default=os.environ.get("THIRD_PARTY_BASE"), help="branch or commit to merge into")
    parser.add_argument("--repo", type=Path, default=REPO_ROOT)
    args = parser.parse_args()
    repo = args.repo.resolve()

    try:
        if args.base:
            base, how = named_base(repo, args.base)
        elif os.environ.get("GITHUB_EVENT_NAME") == "pull_request":
            raise CannotCheck("this pull_request run has no base branch (THIRD_PARTY_BASE); it is not guessed")
        else:
            base, how = guess_base(repo)
        print(f"::notice title=Third-party record base::{how}", flush=True)
        errors, summary = run_check(repo, base)
    except CannotCheck as error:
        print(f"error: third-party records not checked: {error}", file=sys.stderr)
        return 2

    for error in errors:
        print(f"error: {error}", file=sys.stderr)
    print(f"third-party records {'FAILED' if errors else 'ok'}: {summary}")
    return 1 if errors else 0


if __name__ == "__main__":
    sys.exit(main())
