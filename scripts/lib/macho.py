"""What a check needs from a Mach-O file, and the members of a static library. Reads bytes, runs nothing."""
from __future__ import annotations

import struct
from collections.abc import Iterator
from dataclasses import dataclass

PLATFORMS = {1: "macOS", 2: "iOS", 3: "tvOS", 7: "iOS simulator", 8: "tvOS simulator"}
PROCESSORS = {0x0100000C: "arm64", 0x01000007: "x86_64"}
THIN = b"\xcf\xfa\xed\xfe"
FAT = {b"\xca\xfe\xba\xbe": (">IIIII", 2, 3), b"\xca\xfe\xba\xbf": (">IIQQII", 2, 3)}  # and where offset and size are
OLD = (b"\xce\xfa\xed\xfe", b"\xfe\xed\xfa\xce", b"\xfe\xed\xfa\xcf")  # 32 bits, or the other byte order
ARCHIVES = (b"!<arch>\n", b"!<thin>\n")
BITCODE = (b"BC\xc0\xde", b"\xde\xc0\x17\x0b")
OBJECT = 1  # the kind of file: what a compiler makes for a linker
SYMTAB, SEGMENT = 0x2, 0x19
ZERO_FILLED = (0x1, 0xC, 0x12)  # kinds of section that take no room in the file
BUILD_VERSION = 0x32
OLD_VERSIONS = (0x24, 0x25, 0x2F, 0x30)  # one command for each platform, before there was BUILD_VERSION
ENCRYPTION = (0x21, 0x2C)


class NotMachO(ValueError):
    pass


@dataclass(frozen=True)
class Image:
    processor: str
    platform: str  # empty when the file does not say
    lowest: tuple[int, int, int]
    encrypted: bool = False


def system(text: str) -> tuple[int, int, int]:
    """The version of a system as three numbers, so that 17, 17.0 and 17.0.0 are one."""
    parts = [int(part) for part in text.split(".")]
    if len(parts) > 3:
        raise ValueError(f"{text!r} is no version of a system")
    first, second, third = (*parts, 0, 0)[:3]
    return first, second, third


def named(lowest: tuple[int, int, int]) -> str:
    return ".".join(map(str, lowest if lowest[2] else lowest[:2]))


def is_macho(data: bytes) -> bool:
    return data[:4] == THIN or data[:4] in FAT or data[:4] in OLD


def _commands(data: bytes) -> Iterator[tuple[int, int]]:
    """Each load command, and where it is."""
    if data[:4] != THIN:
        raise NotMachO("not a 64-bit Mach-O file")
    count, at = struct.unpack_from("<I", data, 16)[0], 32
    for _ in range(count):
        command, size = struct.unpack_from("<II", data, at)
        if size < 8:
            raise NotMachO("a load command without a size")
        yield command, at
        at += size


def _thin(data: bytes) -> Image:
    platforms, lowest, encrypted = [], (0, 0, 0), False
    for command, at in _commands(data):
        if command == BUILD_VERSION:
            number, version = struct.unpack_from("<II", data, at + 8)
            platforms.append(PLATFORMS.get(number, f"platform {number}"))
            lowest = version >> 16, version >> 8 & 255, version & 255
        elif command in OLD_VERSIONS:
            platforms.append("")
        elif command in ENCRYPTION and struct.unpack_from("<I", data, at + 16)[0]:
            encrypted = True
    if len(platforms) > 1:
        raise NotMachO("more than one load command that names a platform")
    processor = struct.unpack_from("<I", data, 4)[0]
    return Image(PROCESSORS.get(processor, f"processor {processor:#x}"), "".join(platforms), lowest, encrypted)


def images(data: bytes) -> list[Image]:
    """One image, or one for each processor of a universal file."""
    try:
        if data[:4] not in FAT:
            return [_thin(data)]
        layout, offset, size = FAT[data[:4]]
        entries = [
            struct.unpack_from(layout, data, 8 + number * struct.calcsize(layout))
            for number in range(struct.unpack_from(">I", data, 4)[0])
        ]
        if not entries:
            raise NotMachO("a universal file with nothing in it")
        return [_thin(data[entry[offset] : entry[offset] + entry[size]]) for entry in entries]
    except struct.error as error:
        raise NotMachO(f"cut off ({error})") from error


def object_problem(data: bytes) -> str:
    """Why a linker for arm64 would not take this as a whole object file; empty when it would."""
    try:
        if data[:4] != THIN:
            return "no 64-bit Mach-O file"
        processor, _, kind = struct.unpack_from("<3I", data, 4)
        if PROCESSORS.get(processor) != "arm64" or kind != OBJECT:
            return "no object file for arm64"
        end = 0
        for command, at in _commands(data):
            if command == SEGMENT:
                offset, size = struct.unpack_from("<QQ", data, at + 40)
                end = max(end, offset + size)
                for section in range(struct.unpack_from("<I", data, at + 64)[0]):
                    size, offset = struct.unpack_from("<QI", data, at + 72 + 80 * section + 40)
                    if data[at + 72 + 80 * section + 64] not in ZERO_FILLED:
                        end = max(end, offset + size)
            elif command == SYMTAB:
                symbols, count, strings, size = struct.unpack_from("<4I", data, at + 8)
                end = max(end, symbols + 16 * count, strings + size)
        return f"cut off: {len(data)} bytes of {end}" if end > len(data) else ""
    except (struct.error, IndexError) as error:
        return f"cut off ({error})"
    except NotMachO as error:
        return str(error)


def members(library: bytes) -> Iterator[tuple[str, bytes]]:
    """Each member of a static library as `ar` writes it here, without the table of names. Takes an mmap too."""
    if library[:8] != ARCHIVES[0]:
        raise NotMachO("not a static library")
    at = 8
    while at < len(library):
        header = library[at : at + 60]
        if len(header) < 60 or header[58:] != b"`\n":
            raise NotMachO(f"a damaged static library, at byte {at}")
        try:
            name, size = header[:16].rstrip(b" "), int(header[48:58])
            long = int(name[3:]) if name.startswith(b"#1/") else 0
        except ValueError as error:
            raise NotMachO(f"a damaged static library, at byte {at}") from error
        start, end = at + 60, at + 60 + size
        if size < long or end > len(library):
            raise NotMachO(f"a static library that is cut off, at byte {at}")
        if long:
            name = library[start : start + long].rstrip(b"\0")
        if not name.startswith(b"__.SYMDEF"):
            yield name.decode("utf-8", "replace"), library[start + long : end]
        at = end + end % 2
