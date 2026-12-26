"""What the Android checks read from a 64-bit little-endian ELF library, with nothing but Python."""
from __future__ import annotations

import struct
from dataclasses import dataclass, field

LOAD, DYNAMIC = 1, 2
DYNSYM = 11
NEEDED, SONAME = 1, 14


class NotElf(ValueError):
    """The file is not an ELF library that this module can read."""


@dataclass
class Library:
    needed: list[str] = field(default_factory=list)
    soname: str | None = None
    load_alignments: list[int] = field(default_factory=list)
    defined: set[str] = field(default_factory=set)
    undefined: set[str] = field(default_factory=set)


def _text(data: bytes, table: int, offset: int) -> str:
    start = table + offset
    return data[start : data.index(b"\0", start)].decode("ascii", "replace")


def read(data: bytes) -> Library:
    if data[:6] != b"\x7fELF\x02\x01":
        raise NotElf("not a 64-bit little-endian ELF file")
    try:
        return _read(data)
    except (struct.error, IndexError, ValueError) as error:
        raise NotElf(f"damaged ELF file: {error}") from error


def _read(data: bytes) -> Library:
    phoff, shoff = struct.unpack_from("<QQ", data, 0x20)
    phentsize, phnum, shentsize, shnum = struct.unpack_from("<HHHH", data, 0x36)
    library = Library()
    for index in range(phnum):
        kind, _flags, _offset, _vaddr, _paddr, _filesz, _memsz, align = struct.unpack_from(
            "<IIQQQQQQ", data, phoff + index * phentsize
        )
        if kind == LOAD:
            library.load_alignments.append(align)
    sections = [
        struct.unpack_from("<IIQQQQIIQQ", data, shoff + index * shentsize) for index in range(shnum)
    ]
    tables = [section for section in sections if section[1] == DYNSYM]
    if len(tables) != 1:
        raise ValueError("no table of dynamic symbols")
    _name, _type, _flags, _addr, offset, size, link, _info, _align, entsize = tables[0]
    strings = sections[link][4]
    for at in range(offset + entsize, offset + size, entsize):
        name, info, _other, section, _value, _size = struct.unpack_from("<IBBHQQ", data, at)
        if name and info >> 4:  # a local symbol is nobody's import or export
            (library.defined if section else library.undefined).add(_text(data, strings, name))
    for section in sections:
        if section[1] != 6:  # SHT_DYNAMIC
            continue
        for at in range(section[4], section[4] + section[5], 16):
            tag, value = struct.unpack_from("<QQ", data, at)
            if tag == 0:
                break
            if tag == NEEDED:
                library.needed.append(_text(data, sections[section[6]][4], value))
            elif tag == SONAME:
                library.soname = _text(data, sections[section[6]][4], value)
    return library
