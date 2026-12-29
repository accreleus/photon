#!/usr/bin/env python3
"""The source of the bundled libraries that come from Homebrew, for the source archive of a release.

  scripts/release/gather_homebrew_sources.py <folder>

Into <folder>:
  homebrew-formulae/   for each package that the app takes from a bottle, the formula in the installed package,
                       which is the one it was built with, and the patches that homebrew/core carries for it
  homebrew-cache/      what these formulae download: source archives, resources and patches
  built-in/            the source of the packages whose code comes into a library when Homebrew builds it

The formula is the one inside the installed package (.brew/<name>.rb), which a bottle brings with it. The one of the
same name in homebrew/core may be a later one, so it is never taken instead. Everything is compared with
docs/licenses/gstreamer-macos-release-lock.json (`formulae`, `built_in`), and any of these ends the script with 1:
- a package of the runtime table without a pin, or a pin without its package;
- a package whose receipt does not say that it was poured from a bottle;
- a formula, a patch or an archive that is missing or has another SHA-256;
- a formula in homebrew/core, at its present commit, that names another bottle for this macOS than the lock;
- a package whose licence in the runtime table is not the one of its formula (LICENCE_DIFFERS has the exceptions);
- a source, resource or patch that a formula has a checksum for and that is not among the downloads;
- a patch of a kind that this script does not know.

Which bottle was poured is not looked at: Homebrew's receipt does not name it. Another bottle of the same version
whose formula has the same text is not noticed here. install-locked-gstreamer.sh installs the packages in GitHub
Actions, all from the locked commit.

The packages must be installed, and homebrew/core checked out at the lock's commit
(scripts/build/install-locked-gstreamer.sh). `brew fetch` does the downloads and checks them. Libraries that
Photon builds itself are not here: gather-own-builds.sh lays out their source.
"""
from __future__ import annotations

import hashlib
import json
import os
import re
import shutil
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
LICENCES = ROOT / "docs/licenses"

# Package -> licence in its formula, licence in the runtime table, and why they differ. Both sides are compared.
LICENCE_DIFFERS = {
    # The formula has the whole package, whose programs are under the GPL. The app has only libintl.
    "gettext": ("GPL-3.0-or-later AND LGPL-2.1-or-later", "LGPL-2.1-or-later"),
    # The formula leaves out its resource gst-plugins-rs, which the rsrtp plugin is from.
    "gstreamer": ("LGPL-2.0-or-later AND LGPL-2.1-or-later AND MIT", "LGPL-2.0-or-later AND LGPL-2.1-or-later AND MIT AND MPL-2.0"),
    # The formula leaves out the exception, which PCRE2's LICENCE.md names: it eases the terms for some binaries.
    "pcre2": ("BSD-3-Clause", "BSD-3-Clause WITH PCRE2-exception"),
}


class Wrong(Exception):
    pass


def sha256(path: Path) -> str:
    return hashlib.sha256(path.read_bytes()).hexdigest()


def brew(*arguments: str) -> str:
    return subprocess.run(["brew", *arguments], check=True, stdout=subprocess.PIPE, text=True).stdout.strip()


def table() -> dict[str, tuple[str, str]]:
    """Package -> SHA-256 of its source archive, licence."""
    rows = [r.split("\t") for r in (LICENCES / "gstreamer-macos-runtime.tsv").read_text(encoding="utf-8").splitlines()]
    return {r[0]: (r[4], r[2]) for r in rows if len(r) == 5 and not r[0].startswith("#")}


def licence_of(package: str, formula: str) -> str:
    """The `license` of a formula as an SPDX expression. It knows a single licence and a plain list; another form
    would need a rule of its own."""
    text = re.sub(r"(?m)(?:^|\s)#.*$", "", formula)
    if m := re.search(r'^  license "([^"]+)"$', text, re.M):
        return m[1]
    if m := re.search(r'^  license (all|any)_of: \[\s*("[^"]+"(?:,\s*"[^"]+")*),?\s*\]$', text, re.M):
        return {"all": " AND ", "any": " OR "}[m[1]].join(re.findall(r'"([^"]+)"', m[2]))
    raise Wrong(f"{package}: the formula has no licence in a form that this script knows")


def compare_licence(package: str, formula: str, ours: str) -> None:
    """The licence in the runtime table, which people write, is the one of the formula or a named exception."""
    theirs = licence_of(package, formula)
    # Exact on both sides: a term that is missing, one too many, and OR for AND are all differences.
    want = LICENCE_DIFFERS.get(package, (ours, theirs))
    if (theirs, ours) != want:
        raise Wrong(f"{package}: the formula's licence is {theirs}, the runtime table has {ours}; a person has to look which files the app has")


def patches_of(package: str, formula: str) -> list[str]:
    """The patches of homebrew/core that a formula names. A patch is embedded in its formula (`:DATA`), one of
    homebrew/core's files, or has an address and a checksum; another kind would need a rule of its own."""
    for line in formula.splitlines():
        if re.match(r"\s*patch\b", line) and not re.fullmatch(r"\s*patch( :p\d+)?( do|,? :DATA)", line):
            raise Wrong(f"{package}: a patch of a kind that this script does not know: {line.strip()}")
    return re.findall(r'^\s*file "([^"]+)"', formula, re.M)


def kept_formula(package: str) -> Path:
    """The formula in the installed package."""
    kept = Path(brew("--prefix", package)) / ".brew" / f"{package}.rb"
    if not kept.is_file():
        raise Wrong(f"{package} has no .brew/{package}.rb")
    return kept


def formula_of(package: str, pin: dict, tag: str, folder: Path) -> str:
    """Copy the formula in the installed package, and the patches that it names, and return the formula."""
    kept = kept_formula(package)
    receipt = kept.parent.parent / "INSTALL_RECEIPT.json"
    if not receipt.is_file() or json.loads(receipt.read_text()).get("poured_from_bottle") is not True:
        raise Wrong(f"{package}: its receipt does not say that it was poured from a bottle")
    if sha256(kept) != pin["formula_sha256"]:
        raise Wrong(f"{package}: the formula in the installed package is {sha256(kept)}, the lock has {pin['formula_sha256']}")
    # What homebrew/core names for this macOS. It does not show that this one was poured.
    block = re.search(r"^  bottle do\n(.*?)^  end$", Path(brew("formula", package)).read_text(encoding="utf-8"), re.M | re.S)
    bottles = re.findall(rf'\b(?:{re.escape(tag)}|all): +"([0-9a-f]{{64}})"', block[1] if block else "")
    if bottles != [pin["bottle_sha256"]]:
        raise Wrong(f"{package}: homebrew/core names the bottle {', '.join(bottles) or 'none'}, the lock has {pin['bottle_sha256']}")
    text = kept.read_text(encoding="utf-8")
    shutil.copy(kept, folder / kept.name)
    named, locked = patches_of(package, text), pin.get("patches", {})
    if sorted(named) != sorted(locked):
        raise Wrong(f"{package}: the formula names the patches {named}, the lock has {sorted(locked)}")
    for name in named:
        source, target = Path(brew("--repository", "homebrew/core")) / name, folder / name
        if not source.is_file() or sha256(source) != locked[name]:
            raise Wrong(f"{package}: {name} is missing in homebrew/core or has not the SHA-256 of the lock")
        target.parent.mkdir(parents=True, exist_ok=True)
        shutil.copy(source, target)
        print(f"==> {name}")
    return text


def gather(folder: Path) -> None:
    lock = json.loads((LICENCES / "gstreamer-macos-release-lock.json").read_text(encoding="utf-8"))
    pins, built_in, own = ({k: v for k, v in lock[n].items() if k != "_comment"} for n in ("formulae", "built_in", "rebuilt_libraries"))
    rows = table()
    archives = {package: row[0] for package, row in rows.items()}
    wanted = set(archives) - {o["source"]["package"] for o in own.values()}
    if set(pins) != wanted:
        raise Wrong(f"the lock's `formulae` and the runtime table differ: {', '.join(sorted(set(pins) ^ wanted))}")
    # Also those that Photon builds: their formula is not in the archive, and its licence is still the one to compare.
    for package, (_, licence) in rows.items():
        compare_licence(package, kept_formula(package).read_text(encoding="utf-8"), licence)
    formulae, cache, extra = folder / "homebrew-formulae", folder / "homebrew-cache", folder / "built-in"
    for new in (formulae, cache, extra):
        new.mkdir(parents=True)  # a folder from an earlier run could hide what is missing now
    tag = lock["bottles"]["gstreamer"]["tag"]
    texts = {package: formula_of(package, pins[package], tag, formulae) for package in sorted(pins)}

    subprocess.run([ROOT / "scripts/release/cache-gitlab-sources.sh", cache, *sorted(formulae.glob("*.rb"))], check=True)
    subprocess.run(["brew", "fetch", "--build-from-source", "--retry", *sorted(pins)], check=True,
                   env={**os.environ, "HOMEBREW_CACHE": str(cache)})
    have = {sha256(p) for p in (cache / "downloads").rglob("*") if p.is_file()}
    want = [(package, archives[package]) for package in sorted(pins)]
    want += [(package, s) for package, text in texts.items() for s in re.findall(r'^\s*sha256 "([0-9a-f]{64})"', text, re.M)]
    if missing := [f"{s} of {package}" for package, s in want if s not in have]:
        raise Wrong(f"not among the downloads: {', '.join(missing)}")

    for name, pin in built_in.items():
        target = extra / pin["url"].rsplit("/", 1)[1]
        subprocess.run(["curl", "-fsSL", "--retry", "3", "--max-time", "300", pin["url"], "-o", target], check=True)
        if sha256(target) != pin["sha256"]:
            raise Wrong(f"{target.name} is {sha256(target)}, the lock has {pin['sha256']}")
    print(f"==> {len(rows)} licences compared with the formulae, {len(LICENCE_DIFFERS)} of them differ as named here")
    print(f"==> {len(pins)} formulae from the installed packages, each with the SHA-256 of the lock; {len(want)} checksums "
          f"of the table and the formulae, all among the downloads; {len(built_in)} packages whose code is in a library")


def main() -> int:
    if len(sys.argv) != 2 or sys.argv[1].startswith("-"):
        print(f"usage: {sys.argv[0]} <folder>", file=sys.stderr)
        return 2
    try:
        gather(Path(sys.argv[1]))
    except (Wrong, OSError, ValueError, KeyError, subprocess.CalledProcessError) as error:
        print(f"ERROR: Homebrew's sources: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
