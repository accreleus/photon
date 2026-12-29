#!/usr/bin/env python3
"""List every file that the compiler read for a library, with the GNU licence that each names, and refuse the GPL.

  scripts/build/compiled_files.py --archive <source.tar.gz> --build <folder> [--ninja <file>] --out <list.tsv> <source>

build-libnice-macos.sh and build-libintl-macos.sh run this on what they have just built. The list comes from
the compiler, not from reading the source: from the dependency files that it writes below <build>, for Automake
(.deps/*.Plo) or beside the object (*.d, the option -MD), or from <file>, the output of `ninja -t deps`. <build> is <source> or a folder in it. Every
object file below <build> must have its entry; an object without one fails, and so does a file from a place that
is not known.

A row is: kind, path, SHA-256, licence. The kind is `source` (as it is in the source archive), `made` (written or
changed during the build), `package <name>` (a header of a Homebrew package) or `system` (Apple's SDK and compiler). Paths are
relative to that place, so the list does not depend on the machine. The licence is that of the file's own
header: `LGPL`, `GPL`, `GPL, Bison exception`, `-` when the header names no GNU licence, or `none` when it says
nothing on a licence or a copyright at all. The files of the last kind that are not of the system are counted and
named, for a person to look at.

A file that is not of the system and is under the GPL ends the script with 1. The one exception is made for the
files that --bison-skeleton names, and only if their header has the words of Bison's exception: it lets a larger
work that contains the skeleton of a parser, and is no parser generator, have terms of its own choice.
"""
from __future__ import annotations

import argparse
import hashlib
import re
import subprocess
import sys
import tarfile
from pathlib import Path

HEADER = 12000  # bytes; the longest licence header of the two libraries is below 3000
HOMEBREW = re.compile(r"^(?:/opt/homebrew|/usr/local)/Cellar/([^/]+)/[^/]+/(.+)$")
BISON = "you may create a larger work that contains part or all of the bison parser skeleton and distribute that work under terms of your choice"
# "General Public License" that is not "Lesser" or "Library"; "GNU GPL"; or the GPL or AGPL with a version, as in
# GPL-3.0-or-later, GPLv2, GPL v3, GPL 3 and GPL version 3.
VERSION = r"(?:[ -]?v(?:er(?:sion|\.)?)?[ .]?|[ -]|, ?version )?\d"
GPL = re.compile(rf"(?<!lesser )(?<!library )(?:general public licen[sc]e|gnu a?gpl(?![a-z])|(?<![a-z])a?gpl{VERSION})")
LGPL = re.compile(rf"(?:lesser|library) (?:general public licen[sc]e|gpl)|(?<![a-z])lgpl(?:{VERSION}|(?![a-z]))")
ANY = re.compile(r"licen[sc]|copyright|copyleft|\(c\) |\u00a9|public domain|redistribut|all rights reserved|spdx")


def header(text: str) -> str:
    """The words at the start of a file, without the marks of a comment, in small letters."""
    return re.sub(r"[\s*#/;%\"'\\]+", " ", re.sub(r"(?m)^[\W_]*(?:dnl\s)?", " ", text[:HEADER])).lower()


def licence(text: str) -> str:
    """The GNU licence that the header of a file names."""
    words = header(text)
    if GPL.search(words):
        return "GPL, Bison exception" if BISON in words else "GPL"
    if LGPL.search(words):
        return "LGPL"
    return "-" if ANY.search(words) else "none"


def make_rule(text: str) -> tuple[list[str], list[str]]:
    """The targets and the files of the first rule of a dependency file."""
    rule = re.sub(r"\\\n", " ", text).partition("\n")[0]
    targets, colon, files = rule.partition(": ")
    if not colon:
        raise ValueError("not a dependency file")
    return ([w.replace("\\ ", " ") for w in re.split(r"(?<!\\)\s+", part.strip()) if w] for part in (targets, files))


def named(file: Path) -> Path:
    """The name that an object file has here. Of a source file x.c, libtool makes x.o and .libs/x.o: both are x.lo."""
    folder = file.parent.parent if file.parent.name == ".libs" else file.parent
    lo = folder / (file.stem + ".lo")
    return (lo if lo.is_file() else file).resolve()


def from_automake(build: Path) -> dict[Path, list[Path]]:
    """Object file -> what the compiler read for it, for each object that was built."""
    found: dict[Path, list[Path]] = {}
    for file in sorted([*build.rglob(".deps/*.P*o"), *build.rglob("*.d")]):
        if not file.is_file():
            continue
        text = file.read_text()
        # Not compiled, or compiled by a rule that does not ask for the file: then the object has to have another.
        if not text or text.startswith("# dummy"):
            continue
        targets, files = make_rule(text)
        # Paths are relative to the folder that the compiler ran in: the nearest one above that has the target.
        folder = next((f for f in file.parents if f.is_relative_to(build) and (f / targets[0]).is_file()), None)
        if folder is None:
            raise ValueError(f"{file.relative_to(build)} is for {targets[0]}, which is not there")
        for target in targets:
            found.setdefault(named(folder / target), []).extend(folder / f for f in files)
    return found


def from_ninja(output: str, build: Path) -> dict[Path, list[Path]]:
    found: dict[Path, list[Path]] = {}
    current = None
    for line in output.splitlines():
        if m := re.match(r"^(\S.*): #deps \d+, deps mtime \d+ \((\w+)\)$", line):
            if m[2] != "VALID":
                raise ValueError(f"ninja calls the entry of {m[1]} {m[2]}")
            current = found.setdefault((build / m[1]).resolve(), [])
        elif line.startswith("    ") and current is not None:
            current.append(build / line.strip())
        elif line.strip():
            raise ValueError(f"line of `ninja -t deps` not understood: {line!r}")
    return found


def objects(build: Path) -> list[Path]:
    """The object files of the build."""
    return sorted({named(file) for file in build.rglob("*.o")})


def in_archive(archive: Path) -> dict[str, str]:
    """Path below the archive's one folder -> SHA-256."""
    with tarfile.open(archive) as tar:
        return {m.name.partition("/")[2]: hashlib.sha256(tar.extractfile(m).read()).hexdigest() for m in tar if m.isfile()}


def row(file: Path, source: Path, archive: dict[str, str], system: list[Path]) -> tuple[str, str, str, str]:
    data = file.read_bytes()
    sha, name = hashlib.sha256(data).hexdigest(), licence(data.decode("utf-8", errors="replace"))
    for root in system:
        if file.is_relative_to(root):
            return "system", file.relative_to(root).as_posix(), sha, name
    if m := HOMEBREW.match(str(file)):
        return f"package {m[1]}", m[2], sha, name
    if file.is_relative_to(source):
        path = file.relative_to(source).as_posix()
        return "source" if archive.get(path) == sha else "made", path, sha, name
    raise ValueError(f"{file} is in no place that is known")


def system_folders() -> list[Path]:
    def ask(*command: str) -> Path:
        return Path(subprocess.run(command, check=True, capture_output=True, text=True).stdout.strip()).resolve()

    return [ask("xcrun", "--sdk", "macosx", "--show-sdk-path"), ask("clang", "-print-resource-dir")]


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawTextHelpFormatter)
    parser.add_argument("source", type=Path)
    parser.add_argument("--archive", type=Path, required=True)
    parser.add_argument("--build", type=Path, required=True)
    parser.add_argument("--ninja", type=Path, help="output of `ninja -t deps`")
    parser.add_argument("--bison-skeleton", action="append", default=[], metavar="PATH", help="a parser that Bison wrote, below <source>")
    parser.add_argument("--out", type=Path, required=True)
    args = parser.parse_args(argv)
    try:
        read = from_ninja(args.ninja.read_text(), args.build) if args.ninja else from_automake(args.build)
        built = objects(args.build)
        missing = [o for o in built if o not in read]
        if not built or missing:
            raise ValueError(f"{len(missing)} of {len(built)} object files without an entry" + "".join(f"\n  {m}" for m in missing[:5]))
        archive, system = in_archive(args.archive), system_folders()
        files = {f.resolve(strict=True) for o in built for f in read[o]}
        table = sorted(row(f, args.source.resolve(), archive, system) for f in files)
    except (OSError, ValueError, tarfile.TarError, subprocess.CalledProcessError) as error:
        print(f"ERROR: the list of compiled files: {error}", file=sys.stderr)
        return 1
    args.out.write_text("# kind\tpath\tSHA-256\tGNU licence in the header\n" + "".join("\t".join(r) + "\n" for r in table))
    counts = {k: sum(r[0].split()[0] == k for r in table) for k in ("source", "made", "package", "system")}
    print(f"==> {len(built)} objects, compiled from " + ", ".join(f"{n} {k}" for k, n in counts.items()) + f" files: {args.out.name}")
    if silent := [f"{path} ({kind})" for kind, path, _, name in table if kind != "system" and name == "none"]:
        print(f"    {len(silent)} of these that are not of the system say nothing on a licence or a copyright: {', '.join(silent)}")
    allowed = {path for kind, path, _, name in table if name == "GPL, Bison exception" and path in args.bison_skeleton and kind in ("source", "made")}
    for path in sorted(allowed):
        print(f"    {path}: a parser that Bison wrote, under the GPL with Bison's exception")
    refused = [f"{path} ({kind})" for kind, path, _, name in table if kind != "system" and name.startswith("GPL") and path not in allowed]
    refused += [f"{path} (named as a parser of Bison, and is none)" for path in args.bison_skeleton if path not in allowed]
    for name in refused:
        print(f"ERROR: compiled in, and its header is the GPL's: {name}", file=sys.stderr)
    return bool(refused)


if __name__ == "__main__":
    sys.exit(main())
