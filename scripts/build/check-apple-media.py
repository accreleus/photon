#!/usr/bin/env python3
"""scripts/build/check-apple-media.py: may the iOS or tvOS app be linked with these libraries?

    scripts/build/check-apple-media.py <folder with libGStreamer.a, libssl.a and libcrypto.a> <members of libGStreamer.a>
    scripts/build/check-apple-media.py <library>

For scripts/build/build-apple-media.sh, which makes the folder. The second form looks at the members of one library, whatever
they are named. The first fails, and names the reason, when

  - libGStreamer.a has another number of members than given, or one that is named after OpenSSL;
  - a member of one of the three is no whole Mach-O object for arm64: what the linker cannot read, and what the comparison of
    names in the build script would pass over;
  - libssl.a and libcrypto.a do not name the locked version, or name source files in more than one folder. The check of the
    finished app takes one folder for one build (scripts/release/check-apple-mobile-app.py).

Self-test: scripts/build/test_check_apple_media.py.
"""
from __future__ import annotations

import mmap
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "lib"))
import macho  # noqa: E402
import openssl_lock  # noqa: E402

GSTREAMER, OPENSSL = "libGStreamer.a", ("libssl.a", "libcrypto.a")
# GStreamer's framework names each object after the library that it is from.
TAKEN_OUT = ("libssl_a-", "libcrypto_a-")


def member_problems(path: Path, expected: int | None = None) -> list[str]:
    problems, count = [], 0
    with path.open("rb") as file, mmap.mmap(file.fileno(), 0, access=mmap.ACCESS_READ) as library:
        for name, data in macho.members(library):
            count += 1
            if problem := macho.object_problem(data):
                problems.append(f"{path.name}: {name}: {problem}")
            if expected is not None and name.startswith(TAKEN_OUT):
                problems.append(f"{path.name}: {name}: an object of OpenSSL's is left")
    if not count:
        problems.append(f"{path.name}: no members")
    if expected not in (None, count):
        problems.append(f"{path.name}: {count} members, not {expected}")
    return problems


def check(folder: Path, expected: int, lock: dict) -> list[str]:
    problems = member_problems(folder / GSTREAMER, expected)
    versions: set[str] = set()
    folders: set[str] = set()
    for name in OPENSSL:
        problems += member_problems(folder / name)
        data = (folder / name).read_bytes()
        versions |= openssl_lock.versions(data)
        folders |= openssl_lock.folders(data)
    problems += openssl_lock.lock_problems(lock) + openssl_lock.problems(versions, lock, " and ".join(OPENSSL))
    if len(folders) != 1:
        named = ", ".join(map(repr, sorted(folders))) or "none"
        problems.append(f"{' and '.join(OPENSSL)} name source files in these folders, not in one: {named}")
    return problems


def main(arguments: list[str]) -> int:
    if len(arguments) not in (1, 2) or not all(each.isdecimal() for each in arguments[1:]):
        print("usage: check-apple-media.py <folder> <members of libGStreamer.a> | <library>", file=sys.stderr)
        return 2
    path = Path(arguments[0])
    try:
        problems = check(path, int(arguments[1]), openssl_lock.read()) if arguments[1:] else member_problems(path)
    except (OSError, ValueError) as error:
        problems = [str(error)]
    for problem in problems[:20]:
        print(f"check-apple-media.py: {problem}", file=sys.stderr)
    if len(problems) > 20:
        print(f"check-apple-media.py: and {len(problems) - 20} more", file=sys.stderr)
    return 1 if problems else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
