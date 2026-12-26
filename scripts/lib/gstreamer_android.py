"""The lock and the lists of libgstreamer_android.so, for the script that links it and the one that checks an APK."""
from __future__ import annotations

import json
import re
from dataclasses import dataclass
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
RECORDS = ROOT / "docs" / "licenses"
LOCK = "gstreamer-android-lock.json"
LIBRARIES = "gstreamer-android-libraries.tsv"
PACKAGES = "gstreamer-android-runtime.tsv"
BUILD_RECORD = "build-record.json"

# The classes of the file-level licence scan. Any other, above all "GPL without a choice", stops.
ALLOWED_GPL = ("none", "GPL as one of two choices", "GPL with the Bison exception")


@dataclass(frozen=True)
class Archive:
    kind: str  # plugin, library
    name: str
    package: str
    file: str
    sha256: str  # or "built": this repository's scripts build it, and the build says which it is
    link: str  # whole, used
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
    return json.loads((records / LOCK).read_text())


def archives(records: Path = RECORDS) -> list[Archive]:
    listed = [Archive(*row) for row in _rows(records / LIBRARIES, 8)]
    if len({archive.file for archive in listed}) != len(listed):
        raise ValueError(f"{LIBRARIES}: a file is listed twice")
    for archive in listed:
        if archive.gpl not in ALLOWED_GPL:
            raise ValueError(f"{LIBRARIES}: {archive.name}: {archive.gpl!r} is not allowed")
        if archive.gpl == "none" and re.search(r"\bA?GPL-", archive.licence):
            raise ValueError(f"{LIBRARIES}: {archive.name}: {archive.licence} without a class")
        if re.search(r"\bAGPL-", archive.licence):
            raise ValueError(f"{LIBRARIES}: {archive.name}: {archive.licence}")
    return listed


def packages(records: Path = RECORDS) -> list[Package]:
    return [Package(*row) for row in _rows(records / PACKAGES, 5)]


def plugin(name: str) -> str:
    """The name a plugin registers itself under: the archive's without `gst`."""
    return name.removeprefix("gst")


def version(text: str) -> tuple[int, ...]:
    return tuple(int(part) for part in text.split("."))
