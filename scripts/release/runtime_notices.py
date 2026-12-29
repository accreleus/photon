#!/usr/bin/env python3
"""Complete and check the licence texts of the macOS app's media runtime.

Usage:
  scripts/release/runtime_notices.py stage [--release] <package-table> <Photon.app>
  scripts/release/runtime_notices.py check-app <Photon.app>
  scripts/release/runtime_notices.py native-files <Photon.app>
  scripts/release/runtime_notices.py unite <cargo-tree> <Cargo.toml>
  scripts/release/runtime_notices.py check-tree <cargo-tree> <notices-file>

`stage` runs inside scripts/release/generate-gstreamer-sbom.sh, after that script has copied the
licence files the Homebrew packages install. It adds the texts in
packaging/licenses/gstreamer-macos/texts.tsv (format there), then checks the result. The notices of the
crates in the Rust plugin are one of them; to those it adds the notices of the standard library that the
staged plugin names, from the one record of it (docs/licenses/rust-standard-library.md). With `--release`
any problem fails the build; without it (a dev build, where Homebrew may have moved past the pins) every
problem is a warning, also one with the committed texts.

`check-app` runs in scripts/release/check-macos-bundle-licences.sh and reads only the built app.

A problem is
- a file in the runtime directory that is not a row of texts.tsv, or a row without its file, or a file
  that is not the text the row has the SHA-256 of;
- a bundled library without a text that `REQUIRED` below names for it, or a text without one of its
  lines there. `REQUIRED` does not come from the table, so a row that was dropped, or that has the text
  of another one, fails too;
- a package without a licence text, or an LGPL package without the LGPL text;
- a package of `built_in` in the release lock, whose code is in a bundled library, that the SBOM lacks or does not
  name for that library;
- a licence file that only points to another file which is not there (PCRE2's old COPYING);
- a text or the plugin's notices made for another version than the locked one;
- a libnice that uses GnuTLS, or a libnice or libintl that the SBOM does not call Photon's build;
- plugin notices that are not the committed list with the standard library of the compiler that the
  bundled plugin names, or that lack something the plugin's strings name. The comparison is the one the
  Flatpak's plugin gets: rust_std.py for the standard library, gstreamer_linux_notices.py for the
  crates. The strings are read because the plugin's dependency tree alone is not what ships: Homebrew
  builds all plugins at once, and Cargo unites their features;
- any other bundled library with Rust code in it;
- an SBOM that calls a library Photon-patched that is not, or does not say so of the one that is.

`unite` and `check-tree` serve scripts/release/third-party-notices.sh when it writes the plugin's
notices. The tree is that of the whole workspace, `cargo tree --workspace --prefix depth --format
' {p}'`. `unite` makes every registry crate below the plugin a direct dependency in <Cargo.toml>, and
`check-tree` fails when the notices lack one.

Standard library only, no network access.
"""
from __future__ import annotations

import argparse
import hashlib
import json
import re
import sys
from dataclasses import dataclass
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import embedded_notices  # noqa: E402
import gstreamer_linux_notices  # noqa: E402
import rust_std  # noqa: E402

REPO_ROOT = Path(__file__).resolve().parents[2]
TEXTS_DIR = REPO_ROOT / "packaging" / "licenses" / "gstreamer-macos"
RELEASE_LOCK = REPO_ROOT / "docs" / "licenses" / "gstreamer-macos-release-lock.json"

PLUGIN = "gst-plugin-rtp"
PLUGIN_LIBRARY = "libgstrsrtp.dylib"
PLUGIN_NOTICES = "THIRD-PARTY-NOTICES-gst-plugin-rtp.txt"
PLUGIN_MPL = "gst-plugin-rtp-LICENSE-MPL-2.0"

NATIVE_FOLDERS = ("Contents/Frameworks/", "Contents/PlugIns/", "Contents/Helpers/")
# Mach-O for one processor, 64 and 32 bits, and for several; and `ar`.
NATIVE_MAGIC = (b"\xcf\xfa\xed\xfe", b"\xce\xfa\xed\xfe", b"\xca\xfe\xba\xbe", b"\xca\xfe\xba\xbf", b"!<arch>\n")

PATCHED_LIBRARY = "libgstapplemedia.dylib"
# In the element description that third_party/patches/gst-plugins-bad/0003-*.patch changes.
PATCHED_MARK = b"[photon-patched"

# The libraries that Photon builds from their unchanged source, and how the SBOM begins the note on each.
OWN_LIBRARIES = {
    "libnice.10.dylib": "Photon's build (scripts/build/build-libnice-macos.sh) of ",
    "libintl.8.dylib": "Photon's build (scripts/build/build-libintl-macos.sh) of ",
}
# libnice's imports tell which crypto library it was built with.
LIBNICE = "libnice.10.dylib"
LIBNICE_OPENSSL, LIBNICE_GNUTLS = b"\0_HMAC_Init_ex\0", b"\0_gnutls_"

# Shipped text -> the libraries that need it, and lines it must have: the holders, and for a text that is
# in the app because of its licence alone, its title. After a version bump, look at the sources again.
REQUIRED: dict[str, tuple[tuple[str, ...], tuple[str, ...]]] = {
    "THIRD-PARTY-NOTICES-gst-plugin-rtp.txt": (
        ("libgstrsrtp.dylib",),
        ("libgstrsrtp.dylib: third-party notices",),
    ),
    "gst-plugin-rtp-LICENSE-MPL-2.0": (
        ("libgstrsrtp.dylib",),
        ("Mozilla Public License Version 2.0",),
    ),
    "gettext-COPYING": (
        ("libintl.8.dylib",),
        ("The gettext-runtime package is partially under the LGPL",),
    ),
    "gettext-COPYING.LIB": (
        ("libintl.8.dylib",),
        ("GNU LESSER GENERAL PUBLIC LICENSE Version 2.1, February 1999",),
    ),
    "gettext-AUTHORS": (
        ("libintl.8.dylib",),
        ("Ulrich Drepper",),
    ),
    "glib-COPYING": (
        (
            "libglib-2.0.0.dylib",
            "libgobject-2.0.0.dylib",
            "libgio-2.0.0.dylib",
            "libgmodule-2.0.0.dylib",
        ),
        ("GNU LESSER GENERAL PUBLIC LICENSE Version 2.1",),
    ),
    "glib-SOURCE-NOTICES.txt": (
        ("libgio-2.0.0.dylib", "libglib-2.0.0.dylib"),
        (
            "Dmitry Matveev",
            "2007 Red Hat Inc.",
            "Tim Janik",
            "A.M. Kuchling",
            "Colin Plumb",
            "Julian Seward",
        ),
    ),
    "gstreamer-dtls-LICENSE.txt": (
        ("libgstdtls.dylib",),
        ("Copyright (c) 2014, Ericsson AB.",),
    ),
    "gstreamer-sctp-LICENSE.txt": (
        ("libgstsctp.dylib", "libgstsctp-1.0.0.dylib"),
        ("Copyright (c) 2015, Collabora Ltd.",),
    ),
    "gstreamer-vp9utils-LICENSE.txt": (
        ("libgstcodecparsers-1.0.0.dylib",),
        ("Neither the name of Google, nor the WebM Project",),
    ),
    "gstreamer-xsimd-LICENSE": (
        ("libgstreamer-1.0.0.dylib",),
        (
            "Copyright (c) 2016, Johan Mabille",
            "Copyright (c) 2016, QuantStack",
            "Copyright (c) 2018, Serge Guelton",
        ),
    ),
    "gstreamer-flex-COPYING": (
        ("libgstreamer-1.0.0.dylib",),
        ("You are free to do whatever you please with scanners generated using flex",),
    ),
    "gstreamer-SOURCE-NOTICES.txt": (
        (
            "libgstreamer-1.0.0.dylib",
            "libgstaudio-1.0.0.dylib",
            "libgstcodecparsers-1.0.0.dylib",
            "libgstopus.dylib",
            "libgstosxaudio.dylib",
            "libgstrtp.dylib",
            "libgstsdp-1.0.0.dylib",
            "libgstsrtp.dylib",
            "libgstvideo-1.0.0.dylib",
        ),
        (
            "L. E. Segovia",
            "Johan Mabille",
            "The Regents of the University of California",
            "Takuya OOURA",
            "Copyright (c) 2010, Google Inc.",
            "Zaheer Abbas Merali",
            "Fluendo S.A.",
            "Wim Taymans",
            "Copyright 2011-2013 Collabora Ltd.",
            "Copyright 2011 Intel Corporation",
            "The WebM Project authors",
            "gst-plugins-bad/gst-libs/gst/codecparsers/vp8utils.c",
            "Copyright (c) 2011 Xiph.Org Foundation",
        ),
    ),
    "libnice-SOURCE-NOTICES.txt": (
        ("libnice.10.dylib",),
        ("Copyright 2004--2005, Google Inc.", "Gary S. Brown"),
    ),
    "libusrsctp-SOURCE-NOTICES.txt": (
        ("libusrsctp.2.dylib",),
        (
            "by Cisco Systems, Inc.",
            "by Randall Stewart",
            "by Michael Tuexen",
            "Irene Ruengeler",
            "Brad Penoff",
            "Humaira Kamal",
            "Robin Seggelmann",
            "Lally Singh",
            "The Regents of the University of California",
            "The FreeBSD Foundation",
            "Robert N. M. Watson",
            "WIDE Project",
            "Intel Corporation",
        ),
    ),
    "libx11-SOURCE-NOTICES.txt": (
        ("libX11.6.dylib",),
        (
            "Tektronix",
            "Silicon Graphics Computer Systems",
            "FUJITSU",
            "Sony",
            "Fuji Xerox",
            "TOSHIBA",
            "Wyse Technology",
            "The Open Group",
        ),
    ),
    "libxau-SOURCE-NOTICES.txt": (
        ("libXau.6.dylib",),
        ("Copyright 1988, 1998 The Open Group",),
    ),
    "libxcb-SOURCE-NOTICES.txt": (
        ("libxcb.1.dylib",),
        ("Bart Massey and Jamey Sharp",),
    ),
    "libxdmcp-SOURCE-NOTICES.txt": (
        ("libXdmcp.6.dylib",),
        ("Network Computing Devices", "eay@psych.psy.uq.oz.au"),
    ),
    "openssl@4-SOURCE-NOTICES.txt": (
        ("libcrypto.4.dylib", "libssl.4.dylib"),
        (
            "Richard Levitte",
            "KISA(Korea Information Security Agency)",
            "Kungliga Tekniska Högskolan",
            "Jean-Philippe Aumasson",
            "NTT (Nippon Telegraph and Telephone Corporation)",
            "Iakov Polyak",
            "CRYPTOGAMS",
            "Oracle and/or its affiliates",
            "Siemens AG",
        ),
    ),
    "opus-SOURCE-NOTICES.txt": (
        ("libopus.0.dylib",),
        (
            "Mark Borgerding",
            "Erik de Castro Lopo",
            "Arm Limited",
            "Parrot",
            "Vidyo",
            "Octasic Inc.",
            "Google Inc.",
            "Skype Limited",
        ),
    ),
    "orc-SOURCE-NOTICES.txt": (
        ("liborc-0.4.0.dylib",),
        ("MIPS Technologies, Inc.", "Samsung Electronics", "Loongson Technology Corporation Limited"),
    ),
    "pcre2-sljit-LICENSE": (
        ("libpcre2-8.0.dylib",),
        ("Copyright Zoltan Herczeg",),
    ),
    "pcre2-SOURCE-NOTICES.txt": (
        ("libpcre2-8.0.dylib",),
        ("Original API code Copyright (c) 1997-2012 University of Cambridge",),
    ),
    "srtp-SOURCE-NOTICES.txt": (
        ("libsrtp2.1.dylib",),
        ("Dolby Laboratories, Inc.",),
    ),
    "xcb-proto-COPYING": (
        ("libxcb.1.dylib",),
        (
            "Bart Massey, Jamey Sharp, and Josh Triplett",
        ),
    ),
    "xcb-proto-SOURCE-NOTICES.txt": (
        ("libxcb.1.dylib",),
        (
            "Mikko Torni and Josh Triplett",
        ),
    ),
    "xorgproto-COPYING-x11proto": (
        ("libX11.6.dylib",),
        (
            "The XFree86 Project Inc.",
            "Apollo Computer Inc.",
        ),
    ),
    "xorgproto-SOURCE-NOTICES.txt": (
        ("libX11.6.dylib",),
        (
            "The Open Group",
            "Digital Equipment Corporation",
            "the names of Hewlett Packard or Digital",
            "Oracle and/or its affiliates",
        ),
    ),
    "xtrans-COPYING": (
        ("libX11.6.dylib",),
        (
            "The Open Group",
            "NCR Corporation",
        ),
    ),
    "xtrans-SOURCE-NOTICES.txt": (
        ("libX11.6.dylib",),
        (
            "The Open Group",
            "NCR Corporation",
            "Oracle and/or its affiliates",
        ),
    ),
}

# "<package>-<name>", where the name is what the package calls the file.
SHIPPED_RE = re.compile(r"^(?P<owner>.+?)-(?P<name>(?:COPYING|LICEN[CS]E|COPYRIGHT|NOTICE|AUTHORS).*)$")
LICENCE_NAME_RE = re.compile(r"^(?:COPYING|LICEN[CS]E|COPYRIGHT)")
# A file name inside a text, such as "LICENCE" or "COPYING.LGPL". Case matters.
FILE_TOKEN_RE = re.compile(r"\b(?:COPYING|LICEN[CS]E|COPYRIGHT|NOTICE)(?:[.-][A-Za-z0-9]+)*\b")
# Words that grant or set out the terms, matched after whitespace is folded.
TERMS_RE = re.compile(
    r"permission is hereby granted"
    r"|redistribution and use in source and binary forms"
    r"|permission to use, copy, modify"
    r"|terms and conditions for (?:use|copying)"
    r"|this license (?:document )?incorporates the terms and conditions of version 3"
    r"|this version of the gnu lesser general public license incorporates the terms"
    r"|mozilla public license version 2\.0 =+ 1\. definitions"
    r"|mozilla public license version 1\.1 -+ 1\. definitions",
    re.IGNORECASE,
)
LGPL_RE = re.compile(r"GNU (?:LESSER|LIBRARY) GENERAL PUBLIC LICENSE\s+Version [23]")

TREE_LINE_RE = re.compile(r"^(?P<depth>\d+) (?P<crate>\S+) v(?P<version>\S+)(?P<source>.*)$")
USED_BY_RE = re.compile(r"^  - (\S+) (\S+)(?: <[^>]+>)?$", re.MULTILINE)

STD_WORDS = (
    "The compiler links its standard library into the plugin, with the crates that are inside that. Their\n"
    "notices are among those below, as rust-std. Some of what they name may not be in the plugin: the\n"
    "linker leaves out what is not used. Where there is a choice, all of it is used under the MIT\n"
    "licence, adler2 under 0BSD.\n"
)


@dataclass(frozen=True)
class Text:
    package: str
    version: str
    file_name: str  # in the runtime directory
    path: Path | None  # None: the Homebrew package installs it
    sha256: str
    archive: str
    archive_sha256: str
    member: str


def built_in(lock: Path) -> dict[str, dict]:
    """The packages that are no libraries of their own, whose code is in a bundled library."""
    return {k: v for k, v in json.loads(lock.read_text(encoding="utf-8"))["built_in"].items() if k != "_comment"}


def without_revision(version: str) -> str:
    """Drop Homebrew's revision: 1.28.10_2 is built from the source of 1.28.10."""
    return re.sub(r"_\d+$", "", version)


def sha256(path: Path) -> str:
    return hashlib.sha256(path.read_bytes()).hexdigest()


def load_texts(tsv: Path) -> tuple[list[Text], list[str]]:
    """The rows of texts.tsv, and what is wrong with them or with the files they name."""
    out: list[Text] = []
    problems: list[str] = []
    for lineno, raw in enumerate(tsv.read_text(encoding="utf-8").splitlines(), 1):
        if not raw.strip() or raw.startswith("#"):
            continue
        parts = raw.split("\t")
        if len(parts) != 8 or not all(p.strip() for p in parts):
            problems.append(f"{tsv.name}:{lineno}: expected 8 non-empty tab-separated columns")
            continue
        package, version, name, rel_path, sha, archive, archive_sha, member = parts
        if name in {t.file_name for t in out}:
            problems.append(f"{tsv.name}:{lineno}: a second row for {name}")
            continue
        path = None if rel_path == "-" else tsv.parent / rel_path
        out.append(Text(package, version, name, path, sha, archive, archive_sha, member))
        # One directory for each package and version, so that a row cannot have another package's text.
        if path is not None and package != PLUGIN and not rel_path.startswith(f"{package}-{version}/"):
            problems.append(f"{tsv.name}:{lineno}: {rel_path} is not in {package}-{version}/")
        if path is not None and not path.is_file():
            problems.append(f"{tsv.name}:{lineno}: {rel_path} is missing")
        elif path is not None and sha256(path) != sha:
            problems.append(f"{tsv.name}:{lineno}: SHA-256 of {rel_path} is {sha256(path)}, not {sha}")
    return out, problems


def check_versions(texts: list[Text], versions: dict[str, str]) -> list[str]:
    """Each text was taken from the version that the runtime has; the plugin's has GStreamer's."""
    problems = []
    for text in texts:
        have = versions.get("gstreamer" if text.package == PLUGIN else text.package)
        if have is None or text.version != without_revision(have):
            problems.append(
                f"{text.file_name} was taken from {text.package} {text.version}, "
                f"and the runtime has {have or 'no such package'}"
            )
    return problems


def check_files(runtime: Path, texts: list[Text]) -> list[str]:
    """The directory holds the texts of the table, all of them, unchanged, and nothing else.

    `check_plugin` compares the plugin's notices, which have more than the committed file.
    """
    problems = []
    there = {f.name for f in runtime.iterdir()}
    for text in texts:
        if text.file_name not in there:
            problems.append(f"{text.file_name} is missing (texts.tsv lists it for {text.package})")
        elif text.file_name != PLUGIN_NOTICES and sha256(runtime / text.file_name) != text.sha256:
            problems.append(f"{text.file_name} is not the text that texts.tsv lists for {text.package}")
    for name in sorted(there - {t.file_name for t in texts}):
        problems.append(f"{name} is not in texts.tsv")
    return problems


def check_required(runtime: Path, libraries: set[str] | None) -> list[str]:
    """Each library has the texts `REQUIRED` names for it; None stands for all of the libraries."""
    problems = []
    for name, (needed_by, lines) in REQUIRED.items():
        users = [lib for lib in needed_by if libraries is None or lib in libraries]
        if not users:
            continue
        if not (runtime / name).is_file():
            problems.append(f"{', '.join(users)} needs {name}, which is missing")
            continue
        text = " ".join(read(runtime / name).split())
        problems += [
            f"{name} does not have {line!r}, which {', '.join(users)} needs"
            for line in lines
            if line not in text
        ]
    return problems


def has_terms(text: str) -> bool:
    return TERMS_RE.search(" ".join(text.split())) is not None


def read(path: Path) -> str:
    return path.read_bytes().decode("utf-8", errors="replace")


def package_files(runtime: Path, package: str, packages: list[str]) -> list[Path]:
    """The files of `package`; `libnice-gstreamer-COPYING` is not one of `libnice`."""
    prefix = package.replace("/", "_") + "-"
    longer = tuple(
        p.replace("/", "_") + "-" for p in packages if p != package and p.startswith(package + "-")
    )
    return [
        f
        for f in sorted(runtime.iterdir())
        if f.name.startswith(prefix) and not (longer and f.name.startswith(longer))
    ]


def check_pointers(runtime: Path) -> list[str]:
    """A licence file without terms of its own must name files that are beside it."""
    problems = []
    names = {f.name for f in runtime.iterdir()}
    for name in sorted(names - {PLUGIN_NOTICES}):
        m = SHIPPED_RE.match(name)
        if m is None or not LICENCE_NAME_RE.match(m.group("name")):
            continue
        text = read(runtime / name)
        if has_terms(text):
            continue
        targets = sorted(set(FILE_TOKEN_RE.findall(text)) - {m.group("name")})
        if not targets:
            problems.append(f"{name} contains no licence terms and names no file that has them")
        for target in targets:
            beside = [f"{m.group('owner')}-{target}{ext}" for ext in ("", ".md", ".txt")]
            if not any(b in names and has_terms(read(runtime / b)) for b in beside):
                problems.append(f"{name} only points to {target}, which is not there")
    return problems


def check_packages(runtime: Path, packages: list[tuple[str, str]]) -> list[str]:
    """Every `(package, SPDX expression)` needs its own licence text, and the LGPL one if it is LGPL."""
    problems = []
    names = [p for p, _ in packages]
    for package, licence in packages:
        own, all_texts = [], []
        for file in package_files(runtime, package, names):
            m = SHIPPED_RE.match(file.name)
            if m is None or not LICENCE_NAME_RE.match(m.group("name")):
                continue
            all_texts.append(read(file))
            # "pcre2-sljit-LICENSE" is for code inside PCRE2 and does not stand in for PCRE2's own.
            if m.group("owner") == package.replace("/", "_"):
                own.append(all_texts[-1])
        if not any(has_terms(t) for t in own):
            problems.append(f"no licence text for {package}")
        elif "LGPL" in licence and not any(LGPL_RE.search(t) for t in all_texts):
            problems.append(f"{package} is {licence}, and no LGPL text is under its name")
    return problems


def check_plugin_notices(runtime: Path, gstreamer_version: str) -> list[str]:
    """The Rust plugin's notices are there, for this GStreamer, with the MPL-2.0 text."""
    notices = runtime / PLUGIN_NOTICES
    if not notices.is_file():
        return [f"{PLUGIN_NOTICES} is missing (the crates in {PLUGIN_LIBRARY})"]
    problems = []
    text = read(notices)
    made_for = re.search(r"^GStreamer version: (\S+)$", text, re.MULTILINE)
    if made_for is None or made_for.group(1) != gstreamer_version:
        problems.append(
            f"{PLUGIN_NOTICES} was made for GStreamer "
            f"{made_for.group(1) if made_for else 'of an unknown version'}, not {gstreamer_version}"
        )
    if not re.search(r"^Source: https://\S+$", text, re.MULTILINE):
        problems.append(f"{PLUGIN_NOTICES} does not say where the plugin's source is")
    if PLUGIN not in {name for name, _ in USED_BY_RE.findall(text)}:
        problems.append(f"{PLUGIN_NOTICES} does not list {PLUGIN} itself")
    mpl = runtime / PLUGIN_MPL
    if not mpl.is_file() or "Mozilla Public License Version 2.0" not in read(mpl):
        problems.append(f"{PLUGIN_MPL} is missing or is not the MPL-2.0 text")
    return problems


def check_patched(app: Path, files: list[dict[str, str]]) -> list[str]:
    """Photon-patched in the SBOM is the plugin that carries Photon's mark, and the two own builds are named so."""
    problems = []
    for entry in files:
        name = entry["fileName"].rpartition("/")[2]
        path = app / entry["fileName"]
        comment = entry.get("comment", "")
        data = path.read_bytes() if name in (PATCHED_LIBRARY, LIBNICE) and path.is_file() else b""
        if name in OWN_LIBRARIES and not comment.startswith(OWN_LIBRARIES[name]):
            problems.append(f"the SBOM does not say that {name} is Photon's build; a release has that one")
        if name == LIBNICE and (LIBNICE_GNUTLS in data or LIBNICE_OPENSSL not in data):
            problems.append(
                f"{name} is not built with OpenSSL; a release has the one that "
                "scripts/build/build-libnice-macos.sh makes"
            )
        marked = name == PATCHED_LIBRARY and PATCHED_MARK in data
        said = comment.startswith("Photon-patched")
        if said and not marked:
            problems.append(f"the SBOM calls {name} Photon-patched, and it is not")
        elif marked and not said:
            problems.append(f"the SBOM does not say that {name} is Photon-patched")
    return problems


def check_built_in(document: dict, lock: Path) -> list[str]:
    """The SBOM has each package whose code is in a bundled library, and says of the library that it is from it."""
    problems = []
    packages = {p["name"]: p for p in document["packages"]}
    files = {f["SPDXID"]: f["fileName"].rpartition("/")[2] for f in document["files"]}
    named = {
        (files.get(r["spdxElementId"]), r["relatedSpdxElement"])
        for r in document["relationships"]
        if r["relationshipType"] == "GENERATED_FROM"
    }
    for name, pin in built_in(lock).items():
        package = packages.get(name)
        if package is None or (package["versionInfo"], package["licenseDeclared"]) != (pin["version"], pin["licence"]):
            problems.append(f"the SBOM does not have {name} {pin['version']}, whose code is in {', '.join(pin['into'])}")
            continue
        for library in pin["into"]:
            if library in files.values() and (library, package["SPDXID"]) not in named:
                problems.append(f"the SBOM does not say that code of {name} is in {library}")
    return problems


def with_standard_library(listed: str, library: bytes, rows: list[embedded_notices.Row]) -> str:
    """The committed notices of the plugin's crates, and those of the standard library in `library`.

    Raises when the library does not say which Rust built it, or when the record has none for that one.
    """
    version, commit = rust_std.linked(library, rows)
    head, separator, sections = listed.partition("\nLicences in use:\n")
    if not separator:
        raise ValueError(f"{PLUGIN_NOTICES} has no line 'Licences in use:'")
    head += f"\n{STD_WORDS}\n{rust_std.named(version, commit)}\n"
    std = [r for r in rows if r.crate == "rust-std"]
    return embedded_notices.apply_rows(head + separator + sections, std, frozenset({("rust-std", version)}))


def check_plugin(app: Path, notices: Path) -> list[str]:
    """The plugin's notices are the committed ones for the bundled library, and have all that it names."""
    library = app / "Contents" / "PlugIns" / "gstreamer" / PLUGIN_LIBRARY
    if not library.is_file():
        return [f"{PLUGIN_LIBRARY} is not in the app, so {PLUGIN_NOTICES} cannot be compared with it"]
    if not notices.is_file():
        return [f"{PLUGIN_LIBRARY} is bundled without {PLUGIN_NOTICES}"]
    data, text, rows = library.read_bytes(), read(notices), embedded_notices.load_rows(rust_std.TABLE)
    problems = []
    try:
        if text != with_standard_library(read(TEXTS_DIR / PLUGIN_NOTICES), data, rows):
            problems.append(
                f"{PLUGIN_NOTICES} is not the committed text with the standard library that is in {PLUGIN_LIBRARY}"
            )
    except (OSError, ValueError) as error:
        problems.append(f"{PLUGIN_LIBRARY}: {error}")
    std_problems, std = rust_std.problems(data, text, rows)
    crate_problems, crates = gstreamer_linux_notices.crate_problems(data, text)
    print(f"    {PLUGIN_LIBRARY}: {std}\n    {PLUGIN_LIBRARY}: {crates}")
    return problems + [f"{PLUGIN_NOTICES}: {problem}" for problem in std_problems + crate_problems]


def native_files(app: Path) -> list[Path]:
    """What the app bundles beside its own program: each file in the three folders for native code, and a
    Mach-O file or a static archive anywhere else in the app."""
    found = []
    for path in sorted(app.rglob("*")):
        inside = path.relative_to(app).as_posix()
        if path.is_symlink() or not path.is_file() or inside == "Contents/MacOS/Photon":
            continue
        if inside.startswith(NATIVE_FOLDERS):
            found.append(path)
            continue
        with path.open("rb") as fh:
            if fh.read(8).startswith(NATIVE_MAGIC):
                found.append(path)
    return found


def check_other_rust(app: Path) -> list[str]:
    """No bundled library but the plugin has Rust code: nothing would list its crates."""
    forms = (rust_std.RUSTC_RE, rust_std.OWN_CRATE_RE, rust_std.STD_CRATE_RE, gstreamer_linux_notices.ANY_GIT_RE)
    problems = []
    for path in native_files(app):
        if path.name != PLUGIN_LIBRARY:
            data = path.read_bytes()
            if any(form.search(data) for form in forms):
                problems.append(f"{path.name} contains Rust code and has no notices for its crates")
    return problems


def crates_below_plugin(tree: str) -> dict[tuple[str, str], str]:
    """The plugin and all that is below it in the tree: "plugin", "direct" (its own dependencies),
    "registry" or "other" for each `(crate, version)`.

    Cargo prints the dependencies of a crate once, wherever it meets the crate first.
    """
    below: dict[tuple[str, str], set[tuple[str, str]]] = {}
    registry: dict[tuple[str, str], bool] = {}
    path: list[tuple[str, str]] = []
    for line in filter(str.strip, tree.splitlines()):
        m = TREE_LINE_RE.match(line)
        if m is None:
            raise ValueError(f"line of cargo tree not understood: {line!r}")
        depth, crate = int(m["depth"]), (m["crate"], m["version"])
        # A crate from git has its URL, and one of the workspace its directory, in parentheses.
        registry[crate] = "/" not in m["source"]
        path[depth:] = [crate]
        if depth:
            below.setdefault(path[depth - 1], set()).add(crate)
    pending = [crate for crate in registry if crate[0] == PLUGIN]
    if len(pending) != 1:
        raise ValueError(f"cargo tree has {len(pending)} crates named {PLUGIN}, not one")
    found = {pending[0]: "plugin", **{crate: "direct" for crate in below.get(pending[0], ())}}
    pending = [crate for crate in found if found[crate] == "direct"]
    while pending:
        for crate in below.get(pending.pop(), ()):
            if crate not in found:
                found[crate] = "registry" if registry[crate] else "other"
                pending.append(crate)
    return found


def unite(tree: str, manifest: Path) -> None:
    lines = []
    found = crates_below_plugin(tree)
    names = [crate for crate, _ in found]
    for (crate, version), kind in sorted(found.items()):
        if kind == "registry":
            plain = version.partition("+")[0]
            # Cargo refuses two names for one crate, and one name for two versions of it.
            key = crate
            if names.count(crate) > 1:
                key = re.sub(r"[^A-Za-z0-9]", "-", f"{crate}-{plain}")
            lines += [
                f"\n[dependencies.{key}]",
                f'package = "{crate}"',
                f'version = "={plain}"',
                "default-features = false",
            ]
    with manifest.open("a", encoding="utf-8") as fh:
        fh.write("\n".join(lines) + "\n")


def check_tree(tree: str, notices: Path) -> list[str]:
    listed = set(USED_BY_RE.findall(read(notices)))
    return [
        f"{crate} {version} is in the plugin's united tree and not in the notices"
        for crate, version in sorted(crates_below_plugin(tree).keys() - listed)
    ]


def stage(packages: list[tuple[str, str, str]], app: Path, lock: Path, texts_dir: Path) -> list[str]:
    """Add the committed texts to the app and return what is still wrong."""
    runtime = app / "Contents" / "Resources" / "ThirdPartyLicenses" / "runtime"
    gstreamer = json.loads(lock.read_text(encoding="utf-8"))["bottles"]["gstreamer"]["version"]
    packages = packages + [(name, p["version"], p["licence"]) for name, p in built_in(lock).items()]
    texts, problems = load_texts(texts_dir / "texts.tsv")
    problems += check_versions(texts, {name: version for name, version, _ in packages})
    for text in texts:
        target = runtime / text.file_name
        if text.path is not None and target.exists():
            problems.append(f"{text.package} now installs {text.file_name}, which texts.tsv adds")
        elif text.path is not None and text.path.is_file():
            target.write_bytes(text.path.read_bytes())
    library = app / "Contents" / "PlugIns" / "gstreamer" / PLUGIN_LIBRARY
    notices = runtime / PLUGIN_NOTICES
    if library.is_file() and notices.is_file():
        try:
            rows = embedded_notices.load_rows(rust_std.TABLE)
            text = with_standard_library(read(notices), library.read_bytes(), rows)
            notices.write_bytes(text.encode("utf-8"))
        except ValueError:
            pass  # check_plugin says what is wrong
    problems += check_files(runtime, texts)
    problems += check_required(runtime, None)
    problems += check_plugin_notices(runtime, gstreamer)
    problems += check_plugin(app, notices)
    problems += check_packages(runtime, [(name, licence) for name, _, licence in packages])
    problems += check_pointers(runtime)
    return problems


def check_app(app: Path) -> list[str]:
    licences = app / "Contents" / "Resources" / "ThirdPartyLicenses"
    runtime = licences / "runtime"
    sbom = licences / "gstreamer-runtime.spdx.json"
    if not runtime.is_dir() or not sbom.is_file():
        return [f"no runtime licence texts or no SBOM in {licences}"]
    document = json.loads(sbom.read_text(encoding="utf-8"))
    packages = document["packages"]
    versions = {p["name"]: p["versionInfo"] for p in packages}
    texts, problems = load_texts(TEXTS_DIR / "texts.tsv")
    problems += check_versions(texts, versions)
    problems += check_files(runtime, texts)
    problems += check_required(runtime, {f["fileName"].rpartition("/")[2] for f in document["files"]})
    problems += check_patched(app, document["files"])
    problems += check_built_in(document, RELEASE_LOCK)
    problems += check_plugin_notices(runtime, without_revision(versions.get("gstreamer", "unknown")))
    problems += check_packages(runtime, [(p["name"], p["licenseDeclared"]) for p in packages])
    problems += check_pointers(runtime)
    problems += check_plugin(app, runtime / PLUGIN_NOTICES)
    problems += check_other_rust(app)
    return problems


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawTextHelpFormatter)
    commands = parser.add_subparsers(dest="command", required=True)
    stage_parser = commands.add_parser("stage")
    stage_parser.add_argument("--release", action="store_true")
    stage_parser.add_argument("packages", type=Path, help="rows of <package> <version> <SPDX> ...")
    stage_parser.add_argument("app", type=Path)
    app_parser = commands.add_parser("check-app")
    app_parser.add_argument("app", type=Path)
    files_parser = commands.add_parser("native-files")
    files_parser.add_argument("app", type=Path)
    unite_parser = commands.add_parser("unite")
    unite_parser.add_argument("tree", type=Path)
    unite_parser.add_argument("manifest", type=Path)
    tree_parser = commands.add_parser("check-tree")
    tree_parser.add_argument("tree", type=Path)
    tree_parser.add_argument("notices", type=Path)
    args = parser.parse_args(argv)

    fatal = True
    try:
        if args.command == "native-files":
            print("\n".join(str(path) for path in native_files(args.app)))
            return 0
        if args.command == "stage":
            fatal = args.release
            rows = [r.split("\t") for r in args.packages.read_text(encoding="utf-8").splitlines() if r]
            problems = stage(
                [(r[0], r[1].split(" ")[0], r[2]) for r in rows], args.app, RELEASE_LOCK, TEXTS_DIR
            )
        elif args.command == "check-app":
            problems = check_app(args.app)
        elif args.command == "check-tree":
            problems = check_tree(read(args.tree), args.notices)
        else:
            unite(read(args.tree), args.manifest)
            problems = []
    except (OSError, ValueError, KeyError) as error:
        print(f"ERROR: runtime licence texts: {error}", file=sys.stderr)
        return 1
    for problem in problems:
        print(f"{'ERROR' if fatal else 'WARNING'}: runtime licence texts: {problem}", file=sys.stderr)
    return 1 if problems and fatal else 0


if __name__ == "__main__":
    raise SystemExit(main())
