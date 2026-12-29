"""Which OpenSSL a finished app names, against docs/licenses/openssl-lock.json.

For the check of the Android app (scripts/lib/gstreamer_android.py) and the one of the iOS and tvOS apps
(scripts/release/check-apple-mobile-app.py).
"""
from __future__ import annotations

import json
import re
from pathlib import Path

LOCK = Path(__file__).resolve().parents[2] / "docs" / "licenses" / "openssl-lock.json"
# OpenSSL's name and version, as the check of the Android app looks for them, and a text of its errors, which is there also
# when nothing asks for its version. The programs for iOS and tvOS hold OpenSSL itself, so there the errors say nothing.
VERSION = re.compile(rb"OpenSSL (\d+\.\d+\.\d+[^ \0]*) ")
ERRORS = b"SSL routines"
# Words of GnuTLS and of what it brings along. libnice can be built with it; here it uses OpenSSL.
GNUTLS = re.compile(rb"(?i)gnutls|nettle|hogweed|GNU MP|__gmp|p11[-_]kit|libtasn1|libidn2|idn2_|unistring")
# The whole text that OpenSSL_version returns, with the day of the release, and LibreSSL's, which has none. Not a notice, a
# path or a sentence with a version in it.
OWN_TEXT = re.compile(
    rb"OpenSSL (\d+\.\d+\.\d+[^ \0]*) {1,2}\d{1,2} [A-Z][a-z]{2} \d{4}(?=\0)|(?<=\0)(LibreSSL \d+\.\d+\.\d+)(?=\0)"
)
PLAIN = re.compile(r"[0-9]+(\.[0-9]+)+")
# The source files that OpenSSL's error messages name, as the compiler was given them. The Rust crate ring and libsrtp have a
# crypto/ too, with the folders that are left out here. A folder that is called openssl/ is not ssl/.
SOURCE = re.compile(
    rb"(?<![\w.+~@-])(?:crypto/(?!chacha/|cipher/|curve25519/|fipsmodule/|hash/|kernel/|limbs/|math/|poly1305/|replay/)"
    rb"|ssl/|providers/|engines/)[\w/]+\.c\0"
)
# What may stand before that, back to the end of the text before it: a path, or nothing. In a program the bytes there can be
# code, and one of them can look like a letter in front of "../": no folder's name ends with a dot.
FOLDER = re.compile(rb"(?:(?:\.\.?|[\w.+~@-]*[\w+~@-])?/)*")
LONGEST = 1024


def read(path: Path = LOCK) -> dict:
    lock = json.loads(path.read_text())
    if not isinstance(lock, dict):
        raise ValueError(f"{path.name} is no list of names and values")
    return lock


def number(text: object) -> tuple[int, ...]:
    if not isinstance(text, str) or not PLAIN.fullmatch(text):
        raise ValueError(f"{text!r} is no plain version number")
    return tuple(int(part) for part in text.split("."))


def versions(data: bytes) -> set[str]:
    return {match.decode("ascii", "replace") for match in VERSION.findall(data)}


def any_openssl(data: bytes) -> str:
    """For a library that must have no OpenSSL: which one it has, or nothing."""
    return ", ".join(sorted(versions(data))) or ("that names no version" if ERRORS in data else "")


def gnutls(data: bytes) -> list[str]:
    return sorted({match.decode().lower() for match in GNUTLS.findall(data)})


def own_versions(data: bytes) -> set[str]:
    return {(match[1] or match[2]).decode("ascii", "replace") for match in OWN_TEXT.finditer(data)}


def folders(data: bytes) -> set[str]:
    """The folders that OpenSSL was compiled from, as far as its messages name them.

    Two folders are two builds. One folder does not prove one build.
    """
    found = set()
    for match in SOURCE.finditer(data):
        before = data[max(0, match.start() - LONGEST) : match.start()]
        folder = before[before.rfind(b"\0") + 1 :]
        if len(folder) < LONGEST and FOLDER.fullmatch(folder):
            found.add(folder.decode("ascii"))
    return found


def lock_problems(lock: dict) -> list[str]:
    """A ValueError when the lock has no two versions to compare."""
    for key in ("version", "lowest"):
        if key not in lock:
            raise ValueError(f"the OpenSSL lock has no {key!r}")
    if number(lock["version"]) < number(lock["lowest"]):
        return [f"the lock's OpenSSL {lock['version']} is below its lowest, {lock['lowest']}"]
    return []


def problems(found: set[str], lock: dict, where: str) -> list[str]:
    """One version, and the lock's. No version at all is a problem too: then nothing says which one it is."""
    if found == {lock["version"]}:
        return []
    return [f"OpenSSL in {where} is {', '.join(sorted(found)) or 'no version'}, the lock has {lock['version']}"]
