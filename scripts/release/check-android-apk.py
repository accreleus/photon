#!/usr/bin/env python3
"""scripts/release/check-android-apk.py: may this APK, with GStreamer in it, leave the build machine?

    scripts/release/check-android-apk.py <app.apk>

Opens the finished APK and compares it with docs/licenses/gstreamer-android-*.{json,tsv,md} and with the texts in
packaging/licenses/gstreamer-android. It fails, and names every reason, when

  - the APK holds another native library than the lock says, or lacks one;
  - libgstreamer_android.so is not the one its build record describes, that record differs from the lock or
    the lists, or the library has a plugin that is not listed or lacks one that is;
  - OpenSSL in the library itself is older than the lowest version in the lock, or the library names GnuTLS;
  - LGPL code is in Photon's own library, or in the app's Java code;
  - a licence text, notice, list or the pointer to the source is missing or is not the repository's.

What it cannot see: an archive in the finished library. A stripped library names none, so for those it relies on the
build record, which the link script writes from the linker's own map, and on the library's SHA-256 in it.

Self-test: scripts/release/test_check_android_apk.py.
"""
from __future__ import annotations

import hashlib
import json
import re
import sys
import zipfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "scripts" / "lib"))
import elf  # noqa: E402
import gstreamer_android as lists  # noqa: E402

TEXTS = ROOT / "packaging" / "licenses" / "gstreamer-android"
PAGE = 16384
NATIVE = "lib/arm64-v8a/"
ASSETS = "assets/licenses/gstreamer/"
RECORD_FILES = ("gstreamer-android.md", lists.LIBRARIES, lists.PACKAGES)
REQUIRED_TEXTS = ("NOTICE.txt", "SOURCE-NOTICES.txt")
REPOSITORY = "https://github.com/accreleus/photon"

# Sentences out of GLib, GObject, GIO, GStreamer and libnice, one that only the compiled library has. A stripped
# library names no function of code that was linked into it, but it keeps its messages.
MARKS = {
    "glib": b"Attempted to register an extended error domain for %s more than once",
    "gobject": b"%s: The source object of type %s has no readable property called '%s'",
    "gio": b"Unable to read socket credentials: %s",
    "gstreamer": b"core elements linked into the GStreamer library",
    "gst base": b"The last sample received in the sink",
    "gst video": b"Could not convert video frame: timeout during conversion",
    "webrtcbin": b"A bin for webrtc connections",
    "libnice": b"Whether the agent is in controlling mode",
}
# Words of GnuTLS and of what it brings along. libnice can be built with it; here it uses OpenSSL.
GNUTLS = re.compile(rb"(?i)gnutls|nettle|hogweed|GNU MP|__gmp|p11[-_]kit|tasn1|idn2|unistring")
LGPL_NAMES = re.compile(r"^(_?gst_|GST_|g_|glib_|nice_|libiconv)")


class Apk:
    def __init__(self, path: Path) -> None:
        self.zip = zipfile.ZipFile(path)
        self.path = path
        self.names = [info.filename for info in self.zip.infolist()]

    def read(self, name: str) -> bytes | None:
        return self.zip.read(name) if name in self.names else None

    def data_offset(self, info: zipfile.ZipInfo) -> int:
        with self.path.open("rb") as file:
            file.seek(info.header_offset + 26)
            sizes = file.read(4)
        return info.header_offset + 30 + int.from_bytes(sizes[:2], "little") + int.from_bytes(sizes[2:], "little")


def native_libraries(apk: Apk, lock: dict) -> list[str]:
    problems = []
    if len(set(apk.names)) != len(apk.names):
        problems.append("the APK holds a file name twice")
    want = {NATIVE + name for name in lock["apk"]["native_libraries"]}
    for info in apk.zip.infolist():
        with apk.zip.open(info) as file:
            is_elf = file.read(4) == b"\x7fELF"
        if info.filename not in want:
            if is_elf or info.filename.endswith((".so", ".a")):
                problems.append(f"{info.filename}: a native library that the lock does not list")
            continue
        want.discard(info.filename)
        if info.compress_type != zipfile.ZIP_STORED or apk.data_offset(info) % PAGE:
            problems.append(f"{info.filename}: must lie uncompressed at a multiple of {PAGE} bytes")
    return problems + [f"{name}: missing" for name in sorted(want)]


def build_record(apk: Apk, library: bytes, lock: dict, archives: list[lists.Archive]) -> list[str]:
    name = ASSETS + lists.BUILD_RECORD
    text = apk.read(name)
    if text is None:
        return [f"{name}: missing"]
    try:
        record = json.loads(text)
        built = record["library"]
        linked = record["archives"]
        problems = []
        if built != {"name": lock["library"]["name"], "sha256": hashlib.sha256(library).hexdigest()}:
            problems.append("libgstreamer_android.so is not the library of the build record")
        for part in ("gstreamer", "openssl"):
            want = {key: lock[part][key] for key in ("version", "sha256")}
            if record[part] != want:
                problems.append(f"{part} is {record[part]}, the lock has {want}")
        listed = {archive.file: archive for archive in archives}
        for file in sorted(linked.keys() - listed.keys()):
            problems.append(f"{file}: linked, but not on the list")
        for file in sorted(listed.keys() - linked.keys()):
            problems.append(f"{file}: on the list, but not linked")
        for file in sorted(listed.keys() & linked.keys()):
            if listed[file].sha256 not in ("built", linked[file]):
                problems.append(f"{file}: SHA-256 {linked[file]}, the list has {listed[file].sha256}")
        return problems
    except (ValueError, KeyError, TypeError, AttributeError) as error:
        return [f"{name}: cannot be read ({error!r})"]


def media_library(data: bytes, lock: dict, archives: list[lists.Archive]) -> list[str]:
    try:
        library = elf.read(data)
    except elf.NotElf as error:
        return [f"libgstreamer_android.so: {error}"]
    problems = []
    if library.soname != lock["library"]["name"]:
        problems.append(f"libgstreamer_android.so calls itself {library.soname}")
    if not library.load_alignments or any(align < PAGE for align in library.load_alignments):
        problems.append(f"libgstreamer_android.so is not aligned for pages of {PAGE} bytes")
    if extra := set(library.needed) - set(lock["library"]["needed"]):
        problems.append(f"libgstreamer_android.so needs {', '.join(sorted(extra))}, which the lock does not list")
    if "JNI_OnLoad" in library.defined:
        problems.append("libgstreamer_android.so exports JNI_OnLoad, which Android would call as the app's")
    has = {match[1] for name in library.defined if (match := re.fullmatch(r"gst_plugin_(\w+)_register", name))}
    want = {lists.plugin(archive.name) for archive in archives if archive.kind == "plugin"}
    problems += [f"plugin {name}: in the library, but not on the list" for name in sorted(has - want)]
    problems += [f"plugin {name}: on the list, but not in the library" for name in sorted(want - has)]

    if found := sorted({match.decode().lower() for match in GNUTLS.findall(data)}):
        problems.append(f"the library names {', '.join(found)}: GnuTLS and its libraries are not on the list")
    versions = {match.decode() for match in re.findall(rb"OpenSSL (\d+\.\d+\.\d+) \d", data)}
    lowest = lock["openssl"]["lowest"]
    if not versions:
        problems.append("the library names no OpenSSL version")
    for version in sorted(versions):
        if lists.version(version) < lists.version(lowest):
            problems.append(f"OpenSSL in the library is {version}, the lock's lowest is {lowest}")
    return problems


def own_library(data: bytes, lock: dict) -> list[str]:
    name = lock["apk"]["own_library"]
    try:
        library = elf.read(data)
    except elf.NotElf as error:
        return [f"{name}: {error}"]
    problems = []
    if lock["library"]["name"] not in library.needed:
        problems.append(f"{name} does not load {lock['library']['name']}")
    if own := sorted(symbol for symbol in library.defined if LGPL_NAMES.match(symbol)):
        problems.append(f"{name} defines {', '.join(own[:5])}: LGPL code belongs in {lock['library']['name']}")
    for part, mark in MARKS.items():
        if mark in data:
            problems.append(f"{name} contains {part}: LGPL code belongs in {lock['library']['name']}")
    return problems


def java_code(apk: Apk) -> list[str]:
    return [
        f"{name}: holds GStreamer's Java code"
        for name in apk.names
        if name.endswith(".dex") and b"Lorg/freedesktop/gstreamer/" in apk.read(name)
    ]


def texts(apk: Apk, records: Path, folder: Path, packages: list[lists.Package]) -> list[str]:
    problems = []
    licences = {path.name: path for path in folder.iterdir() if path.is_file()} if folder.is_dir() else {}
    want = {name: records / name for name in RECORD_FILES} | licences
    problems += [f"packaging/licenses/gstreamer-android/{name}: missing" for name in REQUIRED_TEXTS if name not in licences]
    for package in packages:
        if not any(name.startswith(f"{package.name}-") for name in licences):
            problems.append(f"{package.name}: no licence text in packaging/licenses/gstreamer-android")
    for name, path in sorted(want.items()):
        shipped = apk.read(ASSETS + name)
        if shipped is None:
            problems.append(f"{ASSETS}{name}: missing")
        elif not path.is_file() or shipped != path.read_bytes():
            problems.append(f"{ASSETS}{name}: not the repository's text")
    known = {ASSETS + name for name in (*want, lists.BUILD_RECORD)}
    problems += [f"{name}: not in the repository" for name in apk.names if name.startswith(ASSETS) and name not in known]

    notice = (apk.read(ASSETS + "NOTICE.txt") or b"").decode("utf-8", "replace")
    if "Lesser General Public License" not in notice or "libgstreamer_android.so" not in notice:
        problems.append("NOTICE.txt does not say which library is under the LGPL")
    if REPOSITORY not in notice:
        problems.append(f"NOTICE.txt does not point to the source ({REPOSITORY})")
    for package in packages:
        if "LGPL-" in package.licence and f"{package.name} {package.version}\n" not in notice:
            problems.append(f"NOTICE.txt does not name {package.name} {package.version}")
    return problems


def table_match(archives: list[lists.Archive], packages: list[lists.Package], lock: dict) -> list[str]:
    """The records among themselves: a list that contradicts the lock proves nothing about an APK."""
    problems = []
    used, named = {archive.package for archive in archives}, {package.name for package in packages}
    problems += [f"{name}: linked, but {lists.PACKAGES} has no source for it" for name in sorted(used - named)]
    problems += [f"{name}: in {lists.PACKAGES}, but nothing of it is linked" for name in sorted(named - used)]
    by_name = {package.name: package for package in packages}
    openssl = by_name.get("openssl")
    if openssl and (openssl.version, openssl.sha256) != (lock["openssl"]["version"], lock["openssl"]["sha256"]):
        problems.append("the lock and the package table name different OpenSSL sources")
    for name in ("gstreamer", "gst-plugins-base", "gst-plugins-good", "gst-plugins-bad"):
        if name in by_name and by_name[name].version != lock["gstreamer"]["version"]:
            problems.append(f"the lock and the package table name different versions of {name}")
    return problems


def check(path: Path, records: Path = lists.RECORDS, folder: Path = TEXTS) -> list[str]:
    lock, archives, packages = lists.lock(records), lists.archives(records), lists.packages(records)
    apk = Apk(path)
    problems = table_match(archives, packages, lock) + native_libraries(apk, lock)
    if (media := apk.read(NATIVE + lock["library"]["name"])) is not None:
        problems += build_record(apk, media, lock, archives) + media_library(media, lock, archives)
    if (own := apk.read(NATIVE + lock["apk"]["own_library"])) is not None:
        problems += own_library(own, lock)
    return problems + java_code(apk) + texts(apk, records, folder, packages)


def main(arguments: list[str]) -> int:
    if len(arguments) != 1 or arguments[0].startswith("-"):
        print("usage: check-android-apk.py <app.apk>", file=sys.stderr)
        return 2
    path = Path(arguments[0])
    try:
        problems = check(path)
    except (OSError, ValueError, zipfile.BadZipFile) as error:
        problems = [str(error)]
    if problems:
        print(f"{path}: must not be given out", file=sys.stderr)
        print("\n".join(f"  - {problem}" for problem in problems), file=sys.stderr)
        return 1
    print(f"{path}: as the lock and the lists say")
    print(f"SHA-256 {hashlib.sha256(path.read_bytes()).hexdigest()}")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
