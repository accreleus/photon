#!/usr/bin/env python3
"""The notices that stand only in source files of the GStreamer and libnice the Flatpak bundles.

    scripts/release/gstreamer_linux_notices.py write <sources dir> <build log>
    scripts/release/gstreamer_linux_notices.py check <sources dir> [<build log>]

Many source files are under another licence than their package, stated only in the file, and that text
goes with a binary copy. `write` collects them in packaging/licenses/gstreamer-linux/SOURCE-NOTICES.txt,
which the Flatpak ships. Run it again after a version bump and read the difference.

<sources dir> is what `packaging/flatpak/photon-flatpak.sh sources <dir>` downloads, and <build log> the
output of `photon-flatpak.sh build`. The log says which files were compiled; the headers they include, at
any depth, count too. A header that is found by name only may be one too many, never one too few.

`check` fails when the committed file is not what these sources give. Without a log it takes the files
that the committed file names; with one it also fails when a compiled file is missing there.

Not found this way: code that was copied without any comment. The Rust plugin has its own list
(THIRD-PARTY-NOTICES-gst-plugin-rtp.txt). Standard library only, no network access.
"""
from __future__ import annotations

import difflib
import itertools
import posixpath
import re
import sys
import tarfile
from collections import defaultdict
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[2]
TABLE = REPO_ROOT / "docs" / "licenses" / "gstreamer-linux-runtime.tsv"
TEXTS = REPO_ROOT / "packaging" / "licenses" / "gstreamer-linux"
NOTICES = TEXTS / "SOURCE-NOTICES.txt"

# Files that look like they carry a notice, or are only found by name, and why they do not count.
LEFT_OUT = {
    "gstreamer/gst/gstplugin.c": "names licences that plugins may have",
    "gstreamer/gst/gstplugin.h": "names licences that plugins may have",
    "gst-plugins-bad/sys/v4l2codecs/linux/drm_fourcc.h": "the v4l2codecs plugin is not built",
    "libnice/stun/win32_common.h": "included on Windows only",
}
# Licence texts that a notice only points to: title, where it is from, and the archive member or file.
POINTED_TO = [
    (
        "The licence that dboolhuff.c, dboolhuff.h, vp8utils.c and gstvp8rangedecoder.c point to",
        "gst-plugins-bad",
        "gst-libs/gst/codecparsers/dboolhuff.LICENSE",
    ),
    (
        "The licence that dboolhuff.c and dboolhuff.h of the rtp plugin point to",
        "gst-plugins-good",
        "gst/rtp/dboolhuff.LICENSE",
    ),
    (
        "The licence that the KISS FFT files name by its identifier. From:"
        " https://github.com/mborgerding/kissfft/blob/131.1.0/LICENSES/BSD-3-Clause",
        None,
        "kissfft-BSD-3-Clause",
    ),
    (
        "The licence that gstcpuid.c points to, and that it and gstcpuid.h name by its identifier. From:"
        " https://github.com/xtensor-stack/xsimd/blob/c8d69510cce459ab5d55b950d3a6d4f997d3c70f/LICENSE",
        None,
        "xsimd-LICENSE",
    ),
]
SOURCE_SUFFIXES = (".c", ".cpp", ".h", ".hpp", ".inc", ".orc", ".y", ".l", ".y.in", ".LICENSE")

COMMENT_RE = re.compile(r"/\*.*?\*/|(?:^[ \t]*//[^\n]*\n)+", re.S | re.M)
# Words that only a notice has. The packages' own LGPL and MPL-1.1 headers have none of them.
NOTICE_RE = re.compile(
    r"permission is hereby granted|redistribution and use in source|public domain|without fee"
    r"|without restriction\.|governed by a|licensed under MIT|BSD 3-Clause License"
    r"|SPDX-License-Identifier: (?!LGPL)|permission to use, copy",
    re.I,
)
# The packages' own licences: a comment that names a holder and none of these is a notice in any words.
OWN_RE = re.compile(r"GNU (?:Library|Lesser) General|Mozilla Public License Version 1\.1|LGPL", re.I)
# Where the terms begin; what is before them says whose they are.
TERMS_RE = [
    re.compile(
        r"^\s*(?:Redistribution and use in source|Permission (?:is hereby|to use)|Use of this source code"
        r"|Unless otherwise indicated|You may use|Distributed under)",
        re.M,
    ),
    re.compile(r"^\s*SPDX-License-Identifier", re.M),
]
# A line that names a holder, not the words "copyright holder" or "copyright notice" of the terms.
HOLDER_RE = re.compile(r"copyright ?(?:\(c\)|<?\d{4})|\(c\) ?<?\d{4}|FileCopyrightText", re.I)
OWN_HEADER_END_RE = re.compile(r".*(?:Boston, MA[^\n]*|USA\.?)\n", re.S)
INCLUDE_RE = re.compile(r'^\s*#\s*include\s*[<"]([^>"]+)[>"]', re.M)
RULE = "=" * 80

Files = dict[str, dict[str, str]]  # package -> path in its archive -> text


def table() -> list[tuple[str, str, str, str]]:
    """(package, version, source, pin) of the C packages, in the table's order."""
    rows = [
        line.split("\t")
        for line in TABLE.read_text(encoding="utf-8").splitlines()
        if line and not line.startswith("#")
    ]
    return [(r[0], r[1], r[3], r[4]) for r in rows if ".git#" not in r[3]]


def read_sources(directory: Path) -> Files:
    sources: Files = {}
    for package, _, url, _ in table():
        files = sources[package] = {}
        with tarfile.open(directory / url.rpartition("/")[2]) as archive:
            for member in archive:
                path = member.name.partition("/")[2]
                if member.isfile() and path.endswith(SOURCE_SUFFIXES):
                    files[path] = archive.extractfile(member).read().decode("utf-8", errors="replace")
    return sources


def source_of(package: str, item: str, sources: Files) -> str | None:
    """The source of a meson object: `ext/x/libx.so.p/sub_file.c.o` is `ext/x/sub/file.c`, or with `_`."""
    target, _, name = item.rpartition(".p/")
    directory, name = posixpath.dirname(target), name.removesuffix(".o")
    marks = [i for i, char in enumerate(name) if char == "_"]
    for count in range(4):
        for chosen in itertools.combinations(marks, count):
            path = "".join("/" if i in chosen else char for i, char in enumerate(name))
            path = posixpath.normpath(posixpath.join(directory, path))
            if path in sources[package]:
                return path
    return None


def compiled(log: str, sources: Files) -> set[tuple[str, str]]:
    """The files the build compiled, and every file of these packages that they include."""
    found: set[tuple[str, str]] = set()
    counts: dict[str, int] = defaultdict(int)
    package = ""
    for line in log.splitlines():
        if module := re.search(r"Building module (\S+) in ", line):
            package = module[1]
        item = re.search(r"\] Compiling \S+ object (\S+)", line)
        if not item or package not in sources:
            continue
        counts[package] += 1
        path = source_of(package, item[1], sources)
        if path:
            found.add((package, path))
        elif "meson-generated_" not in item[1]:
            raise SystemExit(f"ERROR: no source found for {package}: {item[1]}")
    if missing := [name for name in sources if not counts[name]]:
        raise SystemExit(f"ERROR: the build log compiles nothing of {', '.join(missing)}")
    # What the generated files are made from.
    found |= {(name, path) for name in sources for path in sources[name] if path.endswith((".orc", ".l", ".y.in"))}

    by_name: dict[str, list[tuple[str, str]]] = defaultdict(list)
    for name, files in sources.items():
        for path in files:
            by_name[posixpath.basename(path)].append((name, path))
    work = list(found)
    while work:
        package, path = work.pop()
        for include in INCLUDE_RE.findall(sources[package][path]):
            beside = (package, posixpath.normpath(posixpath.join(posixpath.dirname(path), include)))
            if beside[1] in sources[package]:
                matches = [beside]
            else:
                matches = [m for m in by_name[posixpath.basename(include)] if f"/{m[1]}".endswith(f"/{include}")]
                matches = [m for m in matches if m[0] == package] or matches
            for match in matches:
                if match not in found and not re.match(r"(?:tests|docs)/", match[1]):
                    found.add(match)
                    work.append(match)
    return found


def plain(comment: str) -> str:
    """A comment without its marks, with its own line breaks."""
    text = re.sub(r"^[ \t]*/\*+-?|\*+/[ \t]*$", "", comment.strip())
    lines = [re.sub(r"^[ \t]*(?:\*+(?!/)|//+)?", "", line).rstrip(" \t*") for line in text.splitlines()]
    indent = min((len(l) - len(l.lstrip()) for l in lines[1:] if l.strip()), default=0)
    lines = [lines[0].strip()] + [line[indent:] for line in lines[1:]] if lines else []
    return re.sub(r"\n{3,}", "\n\n", "\n".join(lines)).strip("\n")


def notices(text: str) -> list[tuple[str, str]]:
    """(whose, terms) of each notice in a file."""
    comments = [plain(comment) for comment in COMMENT_RE.findall(text)]
    found = []
    for comment in comments:
        words = " ".join(comment.split())
        if not NOTICE_RE.search(words) and (OWN_RE.search(words) or not HOLDER_RE.search(words)):
            continue
        start = next((m.start() for m in (r.search(comment) for r in TERMS_RE) if m), 0)
        whose, terms = comment[:start], comment[start:].strip("\n")
        # A file that begins with the package's own header and goes on with the notice.
        whose = OWN_HEADER_END_RE.sub("", whose).strip("\n")
        if not HOLDER_RE.search(comment):
            # The terms alone: the holder is in the file's header.
            header = comments[0].splitlines() if comments else []
            whose = "\n".join([whose, *(line.strip() for line in header if HOLDER_RE.search(line))]).strip("\n")
        found.append((whose, terms))
    return found


def compose(files: set[tuple[str, str]], sources: Files) -> str:
    out = [
        "Notices that stand only in source files of the bundled GStreamer and libnice",
        "",
        "These notices are in source files that are compiled into the libraries and plugins of this package,",
        "or included by them, and in none of the licence files beside this one. They are copied from the",
        "files named, without comment marks. Each package's own licence is in <package>-COPYING, and that of",
        "the usrsctp code in the sctp plugin also in usrsctp-LICENSE.md.",
        "",
        "Written by scripts/release/gstreamer_linux_notices.py from:",
    ]
    for package, version, url, pin in table():
        out += [f"  {package} {version}", f"    Source: {url}", f"    Source SHA-256: {pin}"]
    groups: dict[str, dict[str, list[str]]] = {}
    keys: dict[str, str] = {}
    for package, path in sorted(files):
        name = f"{package}/{path}"
        if name in LEFT_OUT:
            continue
        for whose, terms in notices(sources[package][path]):
            # The same words with other line breaks are the same terms.
            first = keys.setdefault(" ".join(terms.split()), terms)
            groups.setdefault(first, {}).setdefault(whose, []).append(name)
    for terms, holders in groups.items():
        out += ["", RULE]
        for whose, names in holders.items():
            out += ([whose] if whose else []) + ["  Files:"] + [f"    {name}" for name in names] + [""]
        out += ["-" * 40, terms]
    for title, package, name in POINTED_TO:
        text = sources[package][name] if package else (TEXTS / name).read_text(encoding="utf-8")
        out += ["", RULE, title + (f". From: {package}/{name}" if package else ""), "", text.strip("\n")]
    return "\n".join(line.rstrip() for line in "\n".join(out).splitlines()) + "\n"


def named(text: str, sources: Files) -> set[tuple[str, str]]:
    """The files that a notices file names."""
    names = {tuple(line.strip().split("/", 1)) for line in re.findall(r"^    [\w.-]+/\S+$", text, re.M)}
    if unknown := sorted("/".join(n) for n in names if n[1] not in sources.get(n[0], {})):
        raise SystemExit(f"ERROR: {NOTICES.name} names files that the sources do not have: {', '.join(unknown)}")
    return names


def main(argv: list[str]) -> int:
    if not (len(argv) == 3 or (len(argv) == 2 and argv[0] == "check")) or argv[0] not in ("write", "check"):
        print(__doc__, file=sys.stderr)
        return 2
    sources = read_sources(Path(argv[1]))
    committed = NOTICES.read_text(encoding="utf-8") if NOTICES.is_file() else ""
    if len(argv) == 3:
        files = compiled(Path(argv[2]).read_text(encoding="utf-8", errors="replace"), sources)
    else:
        files = named(committed, sources)
    text = compose(files, sources)
    count = len(named(text, sources))
    if argv[0] == "write":
        NOTICES.write_text(text, encoding="utf-8")
        print(f"==> {NOTICES}: the notices of {count} files")
        return 0
    if text != committed:
        lines = difflib.unified_diff(committed.splitlines(), text.splitlines(), "committed", "from the sources", "", "", 0)
        print("\n".join(itertools.islice(lines, 60)), file=sys.stderr)
        print(f"ERROR: {NOTICES.name} is not what these sources give; see `write`", file=sys.stderr)
        return 1
    print(f"==> source notices: {count} files, as in the sources" + (" and the build" if len(argv) == 3 else ""))
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
