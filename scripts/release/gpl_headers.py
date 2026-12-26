#!/usr/bin/env python3
"""Find every file that names the GPL in the source of the bundled GStreamer runtime, and refuse one that nobody has looked at.

  scripts/release/gpl_headers.py [--list <file>] <folder>

<folder> is the source archive of a release before it is packed: gather_homebrew_sources.py and gather-own-builds.sh
have filled it, so it has the archives that the bundled libraries are built from. This script reads the first 12000
bytes of each text file in each of them, code or not, and reports the file if they name the GPL (not only the LGPL),
in whatever connection. An archive inside an archive is reported too, unread.

docs/licenses/gstreamer-macos-gpl-files.tsv says of each reported file why the app does not have it, or, with its
SHA-256, under what terms the app has it. Any of these ends the script with 1:
- an archive of the runtime table or the release lock that is missing, or any archive that cannot be read;
- a reported file without a row, or with more than one;
- a row that no file matches, that gives no reason, or that is for a file in the app and has not its SHA-256.

--list writes all reported files with the reason and the words around the name. This is a search for words: a file under
the GPL that does not say so near its beginning is not found.
"""
from __future__ import annotations

import argparse
import fnmatch
import hashlib
import json
import re
import sys
import tarfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
LICENCES = ROOT / "docs/licenses"
sys.path.insert(0, str(ROOT / "scripts/build"))

import compiled_files  # noqa: E402

ARCHIVES = ("homebrew-cache/downloads/*", "built-in/*", "photon-*/third_party/build/cache/*")
# Wider than for the files that the compiler read: also "GPL" alone.
NAMES = re.compile(compiled_files.GPL.pattern + r"|(?<![a-z])(?<!lesser )(?<!library )a?gpl(?![a-z])")
NESTED = re.compile(r"\.(tar(\.\w+)?|t[gbx]z|zip|jar|whl|gem|crate|7z)$")


class Wrong(Exception):
    pass


def sha256(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def locked() -> dict[str, str]:
    """SHA-256 of each archive that has to be there -> the package's name in the list."""
    lock = json.loads((LICENCES / "gstreamer-macos-release-lock.json").read_text(encoding="utf-8"))
    names = {}
    for line in (LICENCES / "gstreamer-macos-runtime.tsv").read_text(encoding="utf-8").splitlines():
        if line and not line.startswith("#"):
            names.setdefault(line.split("\t")[4], line.split("\t")[0])
    for section in ("rebuilt_libraries", "patched_plugins"):
        for key, entry in lock[section].items():
            if key != "_comment":
                names.setdefault(entry["source"]["sha256"], entry["source"]["package"])
    names |= {entry["sha256"]: key for key, entry in lock["built_in"].items() if key != "_comment"}
    return names


def rows() -> list[dict]:
    found = []
    for line in (LICENCES / "gstreamer-macos-gpl-files.tsv").read_text(encoding="utf-8").splitlines():
        if not line or line.startswith("#"):
            continue
        cells = line.split("\t")
        if len(cells) != 4 or not all(cells):
            raise Wrong(f"a row without its four cells: {line[:100]}")
        row = dict(zip(("package", "path", "app", "why"), cells), files=0)
        if row["app"] != "-" and (not re.fullmatch("[0-9a-f]{64}", row["app"]) or "*" in row["package"] + row["path"]):
            raise Wrong(f"{row['path']}: a file that the app has needs a row of its own with its SHA-256")
        found.append(row)
    return found


def report(archive: Path) -> tuple[str, int, int, list[tuple[str, str, str]]]:
    """The archive's own folder, how many files it has and how many are no text, and for each reported file its path,
    SHA-256 and the words around the name."""
    folder, files, binary, found = "", 0, 0, []
    try:
        with tarfile.open(archive) as tar:
            for member in tar:
                if not member.isfile():
                    continue
                files += 1
                folder, _, path = member.name.removeprefix("./").partition("/")
                data = tar.extractfile(member).read()
                if NESTED.search(path):
                    found.append((path, sha256(data), "an archive"))
                elif b"\0" in data[: compiled_files.HEADER]:
                    binary += 1
                else:
                    words = compiled_files.header(data.decode("utf-8", errors="replace"))
                    if m := NAMES.search(words):
                        found.append((path, sha256(data), words[max(0, m.start() - 60) : m.end() + 60].strip()))
    except (tarfile.TarError, OSError, EOFError) as error:
        raise Wrong(f"{archive.name} cannot be read: {error}") from error
    if not files:
        raise Wrong(f"{archive.name} has no files")
    return folder, files, binary, found


def scan(folder: Path, out: Path | None) -> list[str]:
    need, table, wrong, listed = locked(), rows(), [], []
    archives = {sha256(p.read_bytes()): p for pattern in ARCHIVES for p in sorted(folder.glob(pattern)) if p.is_file()}
    if missing := [name for digest, name in need.items() if digest not in archives]:
        raise Wrong(f"the archive of {', '.join(missing)} is not there")
    for digest, archive in sorted(archives.items(), key=lambda a: (need.get(a[0], "~"), a[1].name)):
        if digest not in need and b"\0" not in (data := archive.read_bytes()[: compiled_files.HEADER]):  # a patch
            if NAMES.search(compiled_files.header(data.decode("utf-8", errors="replace"))):
                wrong.append(f"{archive.name}, which is no archive, names the GPL")
            continue
        top, files, binary, found = report(archive)
        # What a formula downloads besides its own source is in the list under the name of its folder.
        package = need.get(digest, top)
        print(f"    {package}: {files} files, {binary} of them no text, {len(found)} reported")
        for path, sha, words in found:
            fits = [r for r in table if fnmatch.fnmatchcase(package, r["package"]) and fnmatch.fnmatchcase(path, r["path"])]
            for row in fits:
                row["files"] += 1
            if len(fits) != 1:
                wrong.append(f"{package}: {path} has {len(fits) or 'no'} row{'s' if len(fits) > 1 else ''} in the list: {words}")
            elif fits[0]["app"] not in ("-", sha):
                wrong.append(f"{package}: {path} is not the file that the list has: {sha}")
            listed.append((package, path, "yes" if fits and fits[0]["app"] != "-" else "no", fits[0]["why"] if fits else "", words))
    wrong += [f"{r['package']}: no file matches the row {r['path']}" for r in table if not r["files"]]
    if out:
        out.write_text("".join("\t".join(line) + "\n" for line in listed), encoding="utf-8")
    has = sum(r["app"] != "-" for r in table)
    if not wrong:
        print(f"==> {len(archives)} archives: {len(listed)} files name the GPL, each in the list. The app has something of {has} of them; "
              "the list says under what terms")
    return wrong


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawTextHelpFormatter)
    parser.add_argument("folder", type=Path)
    parser.add_argument("--list", type=Path, help="write all reported files here")
    args = parser.parse_args()
    try:
        wrong = scan(args.folder, args.list)
    except (Wrong, OSError, KeyError, ValueError) as error:
        wrong = [str(error)]
    for line in wrong[:40]:
        print(f"ERROR: files that name the GPL: {line}", file=sys.stderr)
    if len(wrong) > 40:
        print(f"ERROR: and {len(wrong) - 40} more", file=sys.stderr)
    return bool(wrong)


if __name__ == "__main__":
    sys.exit(main())
