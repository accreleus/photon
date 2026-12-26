"""The locks and the lists of libgstreamer_android.so, and what the finished library is compared with.

For the script that links it (scripts/build/link-gstreamer-android.py) and the one that checks an APK
(scripts/release/check-android-apk.py).
"""
from __future__ import annotations

import json
import re
import sys
from dataclasses import dataclass
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "scripts" / "lib"))
import elf  # noqa: E402

RECORDS = ROOT / "docs" / "licenses"
LOCK = "gstreamer-android-lock.json"
OPENSSL_LOCK = "openssl-lock.json"
LIBRARIES = "gstreamer-android-libraries.tsv"
PACKAGES = "gstreamer-android-runtime.tsv"
BUILD_RECORD = "build-record.json"
PAGE = 16384
TARGET = "android-arm64"  # build-openssl.sh's name for it

# The archives with a file that has GPL words, each by name: the class that the file-level licence scan gives it,
# and the only GPL expression that its licence may hold. No other archive may have either.
GPL = {
    "gstreamer-1.0": ("GPL with the Bison exception", "GPL-3.0-or-later WITH Bison-exception-2.2"),
    "crypto": ("GPL as one of two choices", ""),
}

# For each archive under the LGPL a text that it has and no other. A stripped library names no function of the code that
# was linked into it, but it keeps its texts. The link script fails when the finished library lacks one, so a text that
# a new version drops is noticed.
MARKS = {
    "gstcoreelements": b"Drops buffers and events or lets them through",
    "gstapp": b"Elements used to communicate with applications",
    "gstaudioconvert": b"Selects between different dithering methods.",
    "gstaudioresample": b"How to interpolate the sinc filter table",
    "gstopus": b"Apply gain if any is specified in the header",
    "gstrtp": b"Extracts H264 video from RTP packets (RFC 3984)",
    "gstrtpmanager": b"Default RTP profile of newly created sessions",
    "gstvideoparsersbad": b"Parses H.264 streams",
    "gstwebrtc": b"Could not create answer. webrtcbin is closed.",
    "gstnice": b"Changing the agent on a nice sink not allowed",
    "gstdtls": b"Received data after the connection was closed",
    "gstsrtp": b"Master key Identifier (NULL means no MKI)",
    "gstsctp": b"These properties cannot be set in this state",
    "gstopensles": b"Output sound using the OpenSL ES APIs",
    "gstwebrtcnice-1.0": b"ICE stream associated with this transport",
    "gstsctp-1.0": b"GstSctpReceiveMetaAPI",
    "gstwebrtc-1.0": b"The amount of data in bytes currently buffered",
    "gstsdp-1.0": b"MIKEY GEN_EXT payload not supported",
    "nice": b"Consent to send has been revoked by the peer",
    "gstcodecparsers-1.0": b"Not enough bytes after start code to identify",
    "gstnet-1.0": b"The port on which the remote server is listening",
    "gio-2.0": b"Unexpected end of message while reading byte.",
    "gstrtp-1.0": b"Generate perfect RTP timestamps when possible",
    "gstpbutils-1.0": b"Microsoft Media Server (MMS) protocol source",
    "gstvideo-1.0": b"Whether to render video frames during preroll",
    "gstallocators-1.0": b"Failed to synchronize DMABuf: %s (%i)",
    "gstaudio-1.0": b"Timestamp alignment threshold in nanoseconds",
    "gstapp-1.0": b"Block push-buffer when max-bytes are queued",
    "gsttag-1.0": b"MusicBrainz release track ID",
    "gstbase-1.0": b"Start time to use if start-time-selection=set",
    "gstreamer-1.0": b"core elements linked into the GStreamer library",
    "gobject-2.0": b"Unable to bind the same property on the same instance",
    "gmodule-2.0": b"g-module-error-quark",
    "glib-2.0": b"Unrepresentable character in conversion input",
    "iconv": b"EXTENDED_UNIX_CODE_PACKED_FORMAT_FOR_JAPANESE",
}
# Of these two plugins the library takes only the elements that the lock names. A text of another element of each.
LEFT_OUT = {
    "gstrtp": b"Extracts MPEG4 audio from RTP packets (RFC 3016)",
    "gstvideoparsersbad": b"Parses VC1 streams",
}
# proxy-libintl: 4 KB that hand each call on. It has no text at all, so it is not seen in another library.
WITHOUT_MARK = {"intl"}

# Words of GnuTLS and of what it brings along. libnice can be built with it; here it uses OpenSSL.
GNUTLS = re.compile(rb"(?i)gnutls|nettle|hogweed|GNU MP|__gmp|p11[-_]kit|libtasn1|libidn2|idn2_|unistring")
# A text of OpenSSL's that is there also when nothing asks for its version.
OPENSSL_MARK = b"SSL routines"
OPENSSL = re.compile(rb"OpenSSL (\d+\.\d+\.\d+[^ \0]*) ")


@dataclass(frozen=True)
class Archive:
    kind: str  # plugin, library
    name: str
    package: str
    file: str
    sha256: str  # or "built": this repository's scripts build it, and the build says which it is
    link: str  # whole, used, or elements: a plugin of which only the lock's elements are taken
    licence: str
    gpl: str


@dataclass(frozen=True)
class Package:
    name: str
    version: str
    licence: str
    source: str
    sha256: str


def _rows(path: Path, columns: int) -> list[list[str]]:
    rows = []
    for number, line in enumerate(path.read_text().splitlines(), 1):
        if not line or line.startswith("#"):
            continue
        row = line.split("\t")
        if len(row) != columns or not all(row):
            raise ValueError(f"{path.name}:{number}: {columns} columns expected, none empty")
        rows.append(row)
    if not rows:
        raise ValueError(f"{path.name}: no rows")
    return rows


def lock(records: Path = RECORDS) -> dict:
    return json.loads((records / LOCK).read_text()) | {"openssl": json.loads((records / OPENSSL_LOCK).read_text())}


def archives(records: Path = RECORDS) -> list[Archive]:
    listed = [Archive(*row) for row in _rows(records / LIBRARIES, 8)]
    if any(len({getattr(archive, key) for archive in listed}) != len(listed) for key in ("name", "file")):
        raise ValueError(f"{LIBRARIES}: a name or a file is listed twice")
    for archive in listed:
        gpl, expression = GPL.get(archive.name, ("none", ""))
        rest = archive.licence.replace(expression, "", 1) if expression else archive.licence
        if archive.gpl != gpl or expression not in archive.licence or re.search(r"(?i)(?<!L)GPL|SSPL", rest):
            raise ValueError(f"{LIBRARIES}: {archive.name}: {archive.licence!r}, {archive.gpl!r} is not allowed")
    return listed


def packages(records: Path = RECORDS) -> list[Package]:
    return [Package(*row) for row in _rows(records / PACKAGES, 5)]


def setting(name: str) -> str:
    """A line of scripts/build/photon-build.sh, which names the NDK and the API level for every script."""
    script = (ROOT / "scripts/build/photon-build.sh").read_text()
    return re.search(rf"^{name}=(.*)$", script, re.M)[1]


def openssl_made(lock: dict) -> dict:
    """What a build record says of OpenSSL."""
    return {key: lock["openssl"][key] for key in ("version", "sha256", "options")} | {"target": TARGET}


def plugin(name: str) -> str:
    """The name a plugin registers itself under: the archive's without `gst`."""
    return name.removeprefix("gst")


def version(text: str) -> tuple[int, ...]:
    return tuple(int(part) for part in text.split("."))


def library_problems(data: bytes, lock: dict, archives: list[Archive]) -> list[str]:
    """What the finished libgstreamer_android.so has or lacks, against the locks and the list."""
    name = lock["library"]["name"]
    try:
        library = elf.read(data)
    except elf.NotElf as error:
        return [f"{name}: {error}"]
    problems = []
    if library.soname != name:
        problems.append(f"{name} calls itself {library.soname}")
    if not library.load_alignments or any(align < PAGE for align in library.load_alignments):
        problems.append(f"{name} is not aligned for pages of {PAGE} bytes")
    if set(library.needed) != set(lock["library"]["needed"]):
        problems.append(f"{name} needs {sorted(library.needed)}, the lock has {lock['library']['needed']}")
    if hooks := sorted(symbol for symbol in library.defined if symbol.startswith("JNI_On")):
        problems.append(f"{name} exports {', '.join(hooks)}, which Android would call as the app's")
    has = {match[1] for symbol in library.defined if (match := re.fullmatch(r"gst_plugin_(\w+)_register", symbol))}
    want = {plugin(archive.name) for archive in archives if archive.kind == "plugin" and archive.link != "elements"}
    problems += [f"plugin {each}: in the library, but not on the list" for each in sorted(has - want)]
    problems += [f"plugin {each}: on the list, but not in the library" for each in sorted(want - has)]
    for archive in archives:
        if archive.name in MARKS and MARKS[archive.name] not in data:
            problems.append(f"{archive.name}: its text is not in the library")
        if archive.name in LEFT_OUT and LEFT_OUT[archive.name] in data:
            problems.append(f"{archive.name}: the library has elements of it that the lock does not name")
    if found := sorted({match.decode().lower() for match in GNUTLS.findall(data)}):
        problems.append(f"the library names {', '.join(found)}: GnuTLS and its libraries are not on the list")
    versions = {match.decode() for match in OPENSSL.findall(data)}
    if versions != {lock["openssl"]["version"]}:
        named = ", ".join(sorted(versions)) or "no version"
        problems.append(f"OpenSSL in the library is {named}, the lock has {lock['openssl']['version']}")
    return problems
