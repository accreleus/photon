#!/usr/bin/env python3
"""scripts/release/check-apple-mobile-app.py: does this iOS or tvOS app name one OpenSSL, the lock's, with the media engine?

    scripts/release/check-apple-mobile-app.py <Photon.app or .ipa>

Reads the finished app and compares it with docs/licenses/openssl-lock.json. It fails, and names every reason, when

  - the app's own program does not have the media engine's texts, or not the text with which the locked OpenSSL names itself;
  - the program, or another native file in the app or beside it in the .ipa, has that text of another version;
  - OpenSSL's messages in the native files name source files in more than one folder: that is code of two builds;
  - the lock's version is below the lowest that the lock allows;
  - a native file is encrypted, for another processor or platform than the app's Info.plist says, or for a newer system;
  - a static library or bitcode is in the app, or something that cannot be read.

What it does not prove is that the program has no part of a second build of OpenSSL. It finds many programs with such a part,
and misses one

  - of objects that have neither a version nor the name of a source file in them, as many of OpenSSL's do;
  - from a source folder of the same name;
  - from a folder whose name has a blank, a comma or a letter outside ASCII;
  - of a build that was made without the names of its source files, as a release build can be.

It does not see a version that is written in another way than OpenSSL's own text either. That no second build is offered to the
linker is the work of scripts/build/build-apple-media.sh. That script also writes down the options that OpenSSL was built with,
which nothing in the app shows. An app from the App Store is encrypted; check the one that was sent there.

shells/photon/apple-mobile/build.sh runs it on every app that it builds with the media engine.
Self-test: scripts/release/test_check_apple_mobile_app.py.
"""
from __future__ import annotations

import os
import plistlib
import posixpath
import sys
import zipfile
import zlib
from collections.abc import Iterator
from dataclasses import dataclass
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "scripts" / "lib"))
import macho  # noqa: E402
import openssl_lock  # noqa: E402
from gstreamer_android import MARKS  # noqa: E402

# One text of each part of the engine that a session needs OpenSSL for. The Android check looks for the same.
ENGINE = {name: MARKS[name] for name in ("gstwebrtc", "gstdtls", "nice")}
PLATFORMS = {
    "iPhoneOS": "iOS",
    "iPhoneSimulator": "iOS simulator",
    "AppleTVOS": "tvOS",
    "AppleTVSimulator": "tvOS simulator",
}
UNREADABLE = (OSError, ValueError, RuntimeError, EOFError, zipfile.BadZipFile, zlib.error)


@dataclass(frozen=True)
class File:
    name: str
    data: bytes
    inside: bool = True  # in the .app folder; a file beside it in the .ipa is looked at, and is never taken for one of the app's


def _stop(error: OSError) -> None:
    raise error


def folder_files(app: Path) -> Iterator[File]:
    for at, folders, names in os.walk(app, onerror=_stop):
        folders.sort()
        for name in folders:
            if os.path.islink(os.path.join(at, name)):
                link = Path(at, name).relative_to(app).as_posix()
                raise ValueError(f"{link} is a symbolic link to a folder, which this check does not follow")
        for name in sorted(names):
            file = Path(at, name)
            if file.is_file():
                yield File(file.relative_to(app).as_posix(), file.read_bytes())


def package_files(package: zipfile.ZipFile) -> Iterator[File]:
    entries = [entry for entry in package.infolist() if not entry.filename.endswith("/") or entry.file_size]
    names = [entry.filename for entry in entries]
    if odd := [name for name in names if name != posixpath.normpath(name).lstrip("/") or name.startswith("../")]:
        raise ValueError(f"the package has a file with the name {odd[0]!r}")
    if twice := sorted({name for name in names if names.count(name) > 1}):
        raise ValueError(f"the package has two files with the name {twice[0]!r}")
    apps = {"/".join(name.split("/")[:2]) for name in names if name.startswith("Payload/") and name.count("/") > 1}
    if len(apps) != 1:
        raise ValueError(f"{len(apps)} apps in the package, not one")
    app = f"{next(iter(apps))}/"
    for entry in entries:
        inside = entry.filename.startswith(app)
        yield File(entry.filename[len(app) :] if inside else entry.filename, package.read(entry), inside)


def files(path: Path) -> Iterator[File]:
    if path.is_dir():
        yield from folder_files(path)
        return
    with zipfile.ZipFile(path) as package:
        yield from package_files(package)


class Info:
    """What the check needs of the app's Info.plist. A ValueError when it does not say it."""

    def __init__(self, data: bytes | None) -> None:
        if data is None:
            raise ValueError("Info.plist is missing")
        try:
            info = plistlib.loads(data)
        except Exception as error:  # plistlib lets out what its two parsers happen to raise
            raise ValueError(f"Info.plist cannot be read ({type(error).__name__}: {error})") from error
        if not isinstance(info, dict):
            raise ValueError("Info.plist is no list of names and values")
        platforms, lowest = info.get("CFBundleSupportedPlatforms"), info.get("MinimumOSVersion")
        listed = [str(each) for each in platforms] if isinstance(platforms, list) else []
        self.program = info.get("CFBundleExecutable")
        if not isinstance(self.program, str) or not self.program:
            raise ValueError("Info.plist names no program (CFBundleExecutable)")
        try:
            self.lowest = macho.system(str(lowest))
            self.platform = PLATFORMS[listed[0]] if len(listed) == 1 else ""
        except (ValueError, KeyError):
            self.platform = ""
        if not self.platform:
            raise ValueError(f"Info.plist does not say that this is an iOS or tvOS app ({', '.join(listed)}; {lowest})")


def image_problems(name: str, data: bytes, info: Info) -> list[str]:
    try:
        images = macho.images(data)
    except macho.NotMachO as error:
        return [f"{name}: {error}"]
    problems = [f"{name} is encrypted: what is in it cannot be seen" for image in images if image.encrypted]
    return problems + [
        f"{name} is for {image.processor}, {image.platform or 'no platform'} {macho.named(image.lowest)}; "
        f"the app is for arm64, {info.platform} {macho.named(info.lowest)}"
        for image in images
        if (image.processor, image.platform) != ("arm64", info.platform) or image.lowest > info.lowest
    ]


def check(path: Path, lock: dict | None = None) -> list[str]:
    lock = lock or openssl_lock.read()
    problems = openssl_lock.lock_problems(lock)
    try:
        return problems + app_problems(path, lock)
    except ValueError as error:
        return [*problems, str(error)]


def app_problems(path: Path, lock: dict) -> list[str]:
    info = Info(next((file.data for file in files(path) if file.inside and file.name == "Info.plist"), None))
    problems = []
    folders: set[str] = set()
    program = False
    for file in files(path):
        if file.data.startswith(macho.ARCHIVES + macho.BITCODE):
            problems.append(f"{file.name}: a static library or bitcode, which no app loads")
            continue
        if not macho.is_macho(file.data):
            continue
        problems += image_problems(file.name, file.data, info)
        folders |= openssl_lock.folders(file.data)
        versions = openssl_lock.own_versions(file.data)
        if file.inside and file.name == info.program:
            program = True
            problems += [
                f"no media engine: the app's program does not have the text of {part}"
                for part, mark in ENGINE.items()
                if mark not in file.data
            ]
            problems += openssl_lock.problems(versions, lock, "the app's program")
        elif versions - {lock["version"]}:
            problems += openssl_lock.problems(versions, lock, file.name)
    if not program:
        problems.append(f"the app's program, {info.program}, is missing or is no native file")
    if len(folders) > 1:
        problems.append(f"code of more than one build of OpenSSL, from the folders {', '.join(map(repr, sorted(folders)))}")
    return problems


def main(arguments: list[str]) -> int:
    if len(arguments) != 1 or arguments[0].startswith("-"):
        print("usage: check-apple-mobile-app.py <Photon.app or .ipa>", file=sys.stderr)
        return 2
    path = Path(arguments[0])
    lock = {}
    try:
        lock = openssl_lock.read()
        problems = check(path, lock)
    except UNREADABLE as error:
        problems = [f"cannot be checked: {error or type(error).__name__}"]
    if problems:
        print(f"{path}: must not be given out", file=sys.stderr)
        print("\n".join(f"  - {problem}" for problem in problems), file=sys.stderr)
        return 1
    print(f"{path}: has the media engine and the text of one OpenSSL, {lock['version']}")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
