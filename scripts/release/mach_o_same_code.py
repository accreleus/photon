#!/usr/bin/env python3
"""Say whether two Mach-O files have the same code and data.

  scripts/release/mach_o_same_code.py <staged library> <installed library>

Ends with 0 when they have, with 3 when they have not and with 1 when it cannot tell.

`generate-gstreamer-sbom.sh` asks this to tell Photon's own build of a plugin from Homebrew's. The whole
files cannot be compared: staging rewrites the load commands of every library, and signing adds a
signature. Neither changes a section. The names of imported and exported symbols are in no section, so
a change in those alone is not seen.
"""

from __future__ import annotations

import struct
import sys
from pathlib import Path


def sections(data: bytes) -> dict[tuple[bytes, bytes], tuple[int, bytes]]:
    """`{(segment, section): (size, contents)}` of a 64-bit Mach-O file for one architecture."""
    if data[:4] != b"\xcf\xfa\xed\xfe":
        raise ValueError("not a 64-bit Mach-O file for one architecture")
    found = {}
    at = 32
    for _ in range(struct.unpack_from("<I", data, 16)[0]):
        command, size = struct.unpack_from("<II", data, at)
        if command == 0x19:  # LC_SEGMENT_64
            for i in range(struct.unpack_from("<I", data, at + 64)[0]):
                name, segment, _, length, offset = struct.unpack_from("<16s16sQQI", data, at + 72 + 80 * i)
                # A zero-filled section has a size and no contents, and so no offset.
                if offset and offset + length > len(data):
                    raise ValueError("the file ends inside a section")
                found[(segment, name)] = (length, data[offset : offset + length] if offset else b"")
        at += size
    if not found:
        raise ValueError("a Mach-O file without sections")
    return found


def main() -> int:
    if len(sys.argv) != 3:
        print(__doc__, file=sys.stderr)
        return 1
    try:
        staged, installed = (sections(Path(name).read_bytes()) for name in sys.argv[1:])
    except (OSError, ValueError, struct.error) as error:
        print(f"ERROR: cannot compare {sys.argv[1]} with {sys.argv[2]}: {error}", file=sys.stderr)
        return 1
    return 0 if staged == installed else 3


if __name__ == "__main__":
    sys.exit(main())
