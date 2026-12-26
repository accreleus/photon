#!/usr/bin/env python3
"""Check how a branch moves the protocol pin, compared with the branch it merges into (#291).

check-protocol-contracts.sh checks the checked-out revision only. This script reads the trees of
the commits (nothing is checked out) and fails when:

  a. any commit in base..head has a `protocol` gitlink that disagrees with its protocol.pin
     (a rebase merge puts every one of those commits into the base branch's history);
  b. the gitlink at head is neither the base branch's revision nor a descendant of it;
  c. head changes the gitlink since the merge base, to something other than the base's revision,
     and the pull request is not a marked pin move.

Run it by hand:

    scripts/check/check-protocol-pin-history.py [--base public/develop] [--head REV] [--pin-move]

Without a base (a dispatched CI run, or by hand) it takes the merge base with the nearest of
origin/develop, origin/main and origin/integration/*: the one with the fewest commits in
candidate..head, then the first by ref name in byte order. It prints which one as a ::notice::.
A head that one of those branches already contains has no commits to check. On a pull_request
event the base is the event's base sha and is never guessed.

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

KNOWN_INCOHERENT lists commits that rule (a) lets through. It names full shas of commits already
in a shared branch's history; rules (b) and (c) have no exceptions.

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
BASE_REFS = ("refs/remotes/origin/develop", "refs/remotes/origin/main", "refs/remotes/origin/integration")
KNOWN_INCOHERENT = {
    # Moved the gitlink by accident and was restored by the next commit (82a732fe). Both reached
    # integration/0.6.9 before this check existed, and that history is not rewritten (#291).
    "c20f6458a1c052d782e9ceb2b8a8cc3ec1096e4e",
    # Meant to change only a comment in ci.yml, and moved the gitlink by accident. Undone by the next
    # commit, a96781f7ac7a2a346d3b52c5108f2ef30f116f77; both are on integration/0.6.9.
    "4261ed8fa955d011e7dc34b8f2e56e8c6f944f37",
}


class CannotCheck(Exception):
    """The inputs or the history needed for a verdict are missing."""


def git(repo: Path, *args: str) -> subprocess.CompletedProcess[str]:
    env = {**os.environ, "GIT_NO_REPLACE_OBJECTS": "1"}
    # A commit subject or protocol.pin need not be UTF-8.
    return subprocess.run(
        ["git", "-C", str(repo), *args], capture_output=True, encoding="utf-8", errors="replace", env=env
    )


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


def require_full_clone(repo: Path) -> None:
    if git_out(repo, "rev-parse", "--is-shallow-repository") != "false":
        raise CannotCheck("this clone is shallow; run git fetch --unshallow (CI needs fetch-depth: 0)")


def guess_base(repo: Path, head: str) -> tuple[str, str]:
    """The merge base with the nearest long-lived branch, and a sentence saying how it was chosen."""
    require_full_clone(repo)
    head = resolve(repo, head)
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
            "no base given, and no origin/develop, origin/main or origin/integration/* shares history "
            "with the head. Fetch them, or name the base: --base, or the protocol_base input"
        )
    distance, ref, base = min(candidates)
    name = ref.removeprefix("refs/remotes/")
    return base, (
        f"base {base} is the merge base with {name}, the nearest of {len(candidates)} candidate "
        f"branch(es): {distance} commit(s) in {name}..head"
    )


def gitlink(repo: Path, commit: str) -> str | None:
    fields = git_out(repo, "ls-tree", commit, "--", "protocol").split()
    return fields[2] if fields and fields[0] == "160000" else None


def coherence_error(repo: Path, commit: str) -> str | None:
    link = gitlink(repo, commit)
    res = git(repo, "show", f"{commit}:protocol.pin")
    subject = git_out(repo, "show", "-s", "--format=%h %s", commit)
    if "\ufffd" in res.stdout:
        return f"commit {subject}: protocol.pin is not UTF-8 text"
    fields = res.stdout.split() if res.returncode == 0 else []
    pinned = fields[1] if len(fields) == 2 and re.fullmatch(r"[0-9a-f]{40}", fields[1]) else None
    if link is not None and link == pinned:
        return None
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


def run_check(repo: Path, base: str, head: str, pin_move: bool) -> tuple[list[str], list[str], str]:
    """Return the broken rules, the exceptions used, and a one line summary."""
    require_full_clone(repo)
    base, head = resolve(repo, base), resolve(repo, head)
    res = git(repo, "merge-base", "--all", base, head)
    if res.returncode != 0:
        raise CannotCheck(f"no merge base between {base} and {head}; history is missing")
    merge_bases = res.stdout.split()

    commits = git_out(repo, "rev-list", "--reverse", f"{base}..{head}").split()
    errors, notes = [], []
    for commit in commits:
        error = coherence_error(repo, commit)
        if error and commit in KNOWN_INCOHERENT:
            notes.append(f"known exception used, rule (a) not applied: {error}")
        elif error:
            errors.append(error)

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
        # A head with the base's revision moves nothing, whatever an older merge base recorded.
        if moved and head_link != base_link and not pin_move:
            errors.append(
                f"this branch changes the protocol gitlink (to {head_link}) without the pin move "
                "marker: restore it, or title the pull request `chore(protocol): ...`"
            )

    summary = f"{len(commits)} commit(s), base {base[:12]}, head {head[:12]}, pin move: {pin_move}"
    return errors, notes, summary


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
            if os.environ.get("GITHUB_EVENT_NAME") == "pull_request":
                raise CannotCheck("this pull_request run has no base sha; it is not guessed")
            args.base, how = guess_base(args.repo, args.head)
            print(f"::notice title=Protocol pin base::{how}")
        pin_move = args.pin_move or MARKER.match(args.title) is not None
        errors, notes, summary = run_check(args.repo, args.base, args.head, pin_move)
    except CannotCheck as error:
        print(f"error: protocol pin history not checked: {error}", file=sys.stderr)
        return 2

    for note in notes:
        print(note)
    for error in errors:
        print(f"error: {error}", file=sys.stderr)
    print(f"protocol pin history {'FAILED' if errors else 'ok'}: {summary}")
    return 1 if errors else 0


if __name__ == "__main__":
    sys.exit(main())
