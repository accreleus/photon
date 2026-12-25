#!/usr/bin/env python3
"""Check how a branch moves the protocol pin, compared with the branch it merges into (#291).

check-protocol-contracts.sh checks the checked-out revision only. This script reads the trees of
the commits (nothing is checked out) and fails when:

  a. any commit in base..head has a `protocol` gitlink that disagrees with its protocol.pin
     (a rebase merge puts every one of those commits into the base branch's history);
  b. the gitlink at head is neither the base branch's revision nor a descendant of it;
  c. head changes the gitlink since the merge base and the pull request is not a marked pin move.

Run it by hand:

    scripts/check/check-protocol-pin-history.py --base public/develop [--head REV] [--pin-move]

The marker is a pull request title of the form `chore(protocol): ...` (or `--title`; without a
title, `--pin-move` says the same). A title, not a label: it is the form every pin move so far has
used, it needs no label set up in the repository, and it works on a local run. A title edit does not
restart a run by itself.

The marker allows forward moves only, and there is no second marker for a move backwards or
sideways. Rolling the protocol back is rare and contract work needs its own sign-off, so it stays a
failing check that a person decides to merge past, with the reason written in the pull request.

A change to protocol.pin alone needs no marker: a new revision without the gitlink fails (a), and a
new label for the same revision does not move the protocol (the head check validates the label).

In CI the values come from the environment (PROTOCOL_BASE, PROTOCOL_HEAD, PR_TITLE,
PROTOCOL_PIN_MOVE), never from text expanded into a shell script: a title is untrusted input.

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
MARKER = re.compile(r"chore\(protocol\)!?: ")


class CannotCheck(Exception):
    """The inputs or the history needed for a verdict are missing."""


def git(repo: Path, *args: str) -> subprocess.CompletedProcess[str]:
    env = {**os.environ, "GIT_NO_REPLACE_OBJECTS": "1"}
    return subprocess.run(["git", "-C", str(repo), *args], capture_output=True, text=True, env=env)


def git_out(repo: Path, *args: str) -> str:
    res = git(repo, *args)
    if res.returncode != 0:
        raise CannotCheck(f"git {' '.join(args)} failed: {res.stderr.strip()}")
    return res.stdout.strip()


def resolve(repo: Path, rev: str) -> str:
    # A CI checkout has other branches only as origin/<name>.
    for candidate in (rev, f"origin/{rev}"):
        res = git(repo, "rev-parse", "--verify", "--quiet", "--end-of-options", f"{candidate}^{{commit}}")
        if res.returncode == 0:
            return res.stdout.strip()
    raise CannotCheck(f"revision {rev!r} is not in this clone; fetch it (CI needs fetch-depth: 0)")


def gitlink(repo: Path, commit: str) -> str | None:
    fields = git_out(repo, "ls-tree", commit, "--", "protocol").split()
    return fields[2] if fields and fields[0] == "160000" else None


def coherence_error(repo: Path, commit: str) -> str | None:
    link = gitlink(repo, commit)
    res = git(repo, "show", f"{commit}:protocol.pin")
    fields = res.stdout.split() if res.returncode == 0 else []
    pinned = fields[1] if len(fields) == 2 and re.fullmatch(r"[0-9a-f]{40}", fields[1]) else None
    if link is not None and link == pinned:
        return None
    subject = git_out(repo, "show", "-s", "--format=%h %s", commit)
    return (
        f"commit {subject}: protocol gitlink ({link or 'missing'}) does not match "
        f"protocol.pin ({pinned or 'missing or malformed'})"
    )


def is_descendant(repo: Path, older: str, newer: str) -> bool:
    protocol = repo / "protocol"
    # Without this, `git -C protocol` in an uninitialized submodule answers from the superproject.
    if not (protocol / ".git").exists():
        raise CannotCheck("protocol submodule is not initialized; run git submodule update --init protocol")
    for sha in (older, newer):
        if git(protocol, "cat-file", "-e", f"{sha}^{{commit}}").returncode != 0:
            raise CannotCheck(f"protocol commit {sha} is missing; run git -C protocol fetch origin {sha}")
    res = git(protocol, "merge-base", "--is-ancestor", older, newer)
    if res.returncode == 0:
        return True
    if res.returncode != 1 or git_out(protocol, "rev-parse", "--is-shallow-repository") != "false":
        raise CannotCheck("protocol history is incomplete; run git -C protocol fetch --unshallow")
    return False


def run_check(repo: Path, base: str, head: str, pin_move: bool) -> tuple[list[str], str]:
    if git_out(repo, "rev-parse", "--is-shallow-repository") != "false":
        raise CannotCheck("this clone is shallow; run git fetch --unshallow (CI needs fetch-depth: 0)")
    base, head = resolve(repo, base), resolve(repo, head)
    res = git(repo, "merge-base", "--all", base, head)
    if res.returncode != 0:
        raise CannotCheck(f"no merge base between {base} and {head}; history is missing")
    merge_bases = res.stdout.split()

    commits = git_out(repo, "rev-list", "--reverse", f"{base}..{head}").split()
    errors = [error for commit in commits if (error := coherence_error(repo, commit))]

    base_link, head_link = gitlink(repo, base), gitlink(repo, head)
    if base_link is None or head_link is None:
        errors.append("no protocol gitlink at the base or at the head")
    else:
        moved = any(gitlink(repo, commit) != head_link for commit in merge_bases)
        if head_link != base_link and not is_descendant(repo, base_link, head_link):
            advice = "" if moved else "; the base branch moved the pin: rebase onto it"
            errors.append(
                f"protocol at head ({head_link}) is not the base revision ({base_link}) "
                f"or a descendant of it{advice}"
            )
        if moved and not pin_move:
            errors.append(
                f"this branch changes the protocol gitlink (to {head_link}) without the pin move "
                "marker: restore it, or title the pull request `chore(protocol): ...`"
            )

    summary = f"{len(commits)} commit(s), base {base[:12]}, head {head[:12]}, pin move: {pin_move}"
    return errors, summary


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--base", default=os.environ.get("PROTOCOL_BASE"), help="branch or commit to merge into")
    parser.add_argument("--head", default=os.environ.get("PROTOCOL_HEAD") or "HEAD")
    parser.add_argument("--title", default=os.environ.get("PR_TITLE", ""), help="pull request title")
    parser.add_argument("--pin-move", action="store_true", default=os.environ.get("PROTOCOL_PIN_MOVE") == "true")
    parser.add_argument("--repo", type=Path, default=REPO_ROOT)
    args = parser.parse_args()

    try:
        if not args.base:
            raise CannotCheck(
                "no base to compare with. Locally: --base <remote>/<branch>. "
                "Dispatched CI: set the protocol_base input to the branch this work merges into"
            )
        pin_move = args.pin_move or MARKER.match(args.title) is not None
        errors, summary = run_check(args.repo, args.base, args.head, pin_move)
    except CannotCheck as error:
        print(f"error: protocol pin history not checked: {error}", file=sys.stderr)
        return 2

    for error in errors:
        print(f"error: {error}", file=sys.stderr)
    print(f"protocol pin history {'FAILED' if errors else 'ok'}: {summary}")
    return 1 if errors else 0


if __name__ == "__main__":
    sys.exit(main())
