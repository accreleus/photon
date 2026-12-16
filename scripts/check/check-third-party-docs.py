#!/usr/bin/env python3
"""Check vendored crates under third_party/ against their PHOTON.md and licence files (#63).

Rules enforced:
  1. Inventory: every vendored crate directory `third_party/<crate>/` (any immediate subdirectory
     containing `Cargo.toml`; non-crate directories such as `third_party/patches/` are ignored)
     must carry a non-empty `PHOTON.md` and at least one non-empty licence file (`LICENSE`,
     `LICENSE-*`, `LICENSE.*`, `LICENCE*`, `COPYING*`).
  2. Drift: whenever any file under `third_party/<crate>/` changes relative to the merge-base with
     `develop` (committed, staged, unstaged, or untracked), `third_party/<crate>/PHOTON.md` must
     also change in the same diff.

Usage:
    scripts/check/check-third-party-docs.py [--repo DIR] [--base REF]
"""
from __future__ import annotations

import argparse
import os
import subprocess
import sys
from pathlib import Path

DEVELOP_REFS = ("origin/develop", "public/develop", "develop")
LICENSE_PREFIXES = ("license", "licence", "copying")


def _git(repo: Path, *args: str, check: bool = True) -> subprocess.CompletedProcess[str]:
    return subprocess.run(
        ["git", "-C", str(repo), *args],
        capture_output=True,
        text=True,
        check=check,
    )


def discover_crates(repo: Path) -> list[Path]:
    """Return sorted vendored crate directories under `third_party/` (those with Cargo.toml)."""
    third_party = repo / "third_party"
    if not third_party.is_dir():
        return []
    crates: list[Path] = []
    for entry in sorted(third_party.iterdir()):
        if entry.is_dir() and (entry / "Cargo.toml").is_file():
            crates.append(entry)
    return crates


def has_license_file(crate_dir: Path) -> bool:
    """True when `crate_dir` contains at least one non-empty regular licence file at its root."""
    for entry in crate_dir.iterdir():
        name_lower = entry.name.lower()
        matches = any(
            name_lower == prefix
            or name_lower.startswith(prefix + "-")
            or name_lower.startswith(prefix + ".")
            for prefix in LICENSE_PREFIXES
        )
        if not matches:
            continue
        # `is_file()` follows symlinks and returns False for broken symlinks.
        if entry.is_file() and entry.stat().st_size > 0:
            return True
    return False


def check_inventory(repo: Path) -> list[str]:
    """Return error strings for any crate missing a non-empty PHOTON.md or licence file."""
    errors: list[str] = []
    for crate_dir in discover_crates(repo):
        rel = crate_dir.relative_to(repo).as_posix()
        photon_md = crate_dir / "PHOTON.md"
        if not (photon_md.is_file() and photon_md.stat().st_size > 0):
            errors.append(f"{rel}: missing non-empty PHOTON.md")
        if not has_license_file(crate_dir):
            errors.append(f"{rel}: missing non-empty LICENSE file (LICENSE / LICENSE-APACHE / LICENSE-MIT)")
    return errors


def resolve_merge_base(repo: Path, explicit_base: str | None) -> tuple[str | None, str | None]:
    """Return `(merge_base_sha, ref_name)` against `explicit_base` or the closest develop ref.

    Raises `ValueError` if `explicit_base` is given and cannot be resolved.
    Returns `(None, None)` if no develop ref exists in the repo.
    """
    if explicit_base is not None:
        res = _git(repo, "merge-base", explicit_base, "HEAD", check=False)
        if res.returncode != 0:
            raise ValueError(f"cannot resolve merge-base with '{explicit_base}': {res.stderr.strip()}")
        return res.stdout.strip(), explicit_base

    best: tuple[int, str, str] | None = None
    for ref in DEVELOP_REFS:
        mb_res = _git(repo, "merge-base", ref, "HEAD", check=False)
        if mb_res.returncode != 0:
            continue
        mb = mb_res.stdout.strip()
        if not mb:
            continue
        count_res = _git(repo, "rev-list", "--count", f"{mb}..HEAD", check=False)
        if count_res.returncode != 0:
            continue
        distance = int(count_res.stdout.strip())
        if best is None or distance < best[0]:
            best = (distance, mb, ref)

    if best is None:
        return None, None
    return best[1], best[2]


def changed_files_since(repo: Path, base_sha: str) -> set[str]:
    """Return repo-relative POSIX paths changed since `base_sha` (committed, staged, unstaged, untracked)."""
    paths: set[str] = set()
    # `git diff --name-only <base>` covers committed + staged + unstaged changes vs `<base>`.
    diff_res = _git(repo, "diff", "--name-only", "-z", base_sha, "--", "third_party")
    for raw in diff_res.stdout.split("\0"):
        if raw:
            paths.add(raw)
    # Include newly added untracked files under third_party/.
    untracked_res = _git(repo, "ls-files", "--others", "--exclude-standard", "-z", "--", "third_party")
    for raw in untracked_res.stdout.split("\0"):
        if raw:
            paths.add(raw)
    return paths


def check_diff(repo: Path, base_sha: str) -> list[str]:
    """Fail when any file under `third_party/<crate>/` changed without its `PHOTON.md`."""
    crate_names = {c.name for c in discover_crates(repo)}
    changed = changed_files_since(repo, base_sha)

    touched: dict[str, list[str]] = {}
    for rel in sorted(changed):
        parts = Path(rel).parts
        if len(parts) < 3 or parts[0] != "third_party":
            continue
        crate = parts[1]
        if crate not in crate_names:
            continue
        touched.setdefault(crate, []).append(rel)

    errors: list[str] = []
    for crate, files in sorted(touched.items()):
        photon_rel = f"third_party/{crate}/PHOTON.md"
        if photon_rel not in changed:
            listed = ", ".join(files)
            errors.append(
                f"third_party/{crate}: changed without updating {photon_rel} in the same diff ({listed})"
            )
    return errors


def run_check(repo: Path, explicit_base: str | None = None) -> tuple[int, list[str], list[str]]:
    """Run inventory and diff checks. Returns `(exit_code, messages, errors)`."""
    messages: list[str] = []
    errors: list[str] = []

    crates = discover_crates(repo)
    errors.extend(check_inventory(repo))

    try:
        base_sha, ref_name = resolve_merge_base(repo, explicit_base)
    except ValueError as exc:
        errors.append(str(exc))
        return 1, messages, errors

    if base_sha is None:
        if os.environ.get("CI"):
            errors.append(
                "check-third-party-docs: no develop ref to diff against in CI; fetch full history (fetch-depth: 0)"
            )
            return 1, messages, errors
        messages.append(
            "check-third-party-docs: warning: no develop ref found; checking working-tree diff against HEAD only"
        )
        head_res = _git(repo, "rev-parse", "--verify", "HEAD", check=False)
        if head_res.returncode == 0:
            errors.extend(check_diff(repo, head_res.stdout.strip()))
    else:
        errors.extend(check_diff(repo, base_sha))
        messages.append(
            f"check-third-party-docs: ok ({len(crates)} crate(s), base {ref_name} @ {base_sha[:10]})"
        )

    return (1 if errors else 0), messages, errors


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument(
        "--repo",
        type=Path,
        default=Path(__file__).resolve().parents[2],
        help="path to the git repository root (default: this script's repo)",
    )
    parser.add_argument(
        "--base",
        default=None,
        help="git ref to compute merge-base against (default: closest of origin/develop, public/develop, develop)",
    )
    args = parser.parse_args(argv)

    code, messages, errors = run_check(args.repo.resolve(), args.base)
    for err in errors:
        print(f"ERROR: {err}", file=sys.stderr)
    if code == 0:
        for msg in messages:
            print(msg)
    else:
        for msg in messages:
            print(msg, file=sys.stderr)
    return code


if __name__ == "__main__":
    raise SystemExit(main())
