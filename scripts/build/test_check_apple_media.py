#!/usr/bin/env python3
"""Tests for scripts/build/check-apple-media.py: good libraries, and one made wrong on purpose for each case.

The libraries are made here, with small object files in them.
"""
from __future__ import annotations

import contextlib
import importlib.util
import io
import shutil
import struct
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
sys.dont_write_bytecode = True

spec = importlib.util.spec_from_file_location("check_apple_media", ROOT / "scripts/build/check-apple-media.py")
check = importlib.util.module_from_spec(spec)
sys.modules[spec.name] = check
spec.loader.exec_module(check)

LOCK = check.openssl_lock.read()
ARM64, X86_64 = 0x0100000C, 0x01000007


def compiled(text: bytes = b"", processor: int = ARM64, kind: int = 1) -> bytes:
    """An object file: a segment with a section that holds the text and one that takes no room, and a table of one name."""
    size = 72 + 80 * 2 + 24
    start = 32 + size
    table = start + len(text)
    segment = struct.pack("<II16sQQQQIIII", 0x19, 72 + 160, b"", 0, len(text), start, len(text), 7, 7, 2, 0)
    segment += struct.pack("<16s16sQQ8I", b"__cstring", b"__TEXT", 0, len(text), start, 0, 0, 0, 2, 0, 0, 0)
    segment += struct.pack("<16s16sQQ8I", b"__bss", b"__DATA", 0, 1 << 20, 0, 0, 0, 0, 1, 0, 0, 0)
    names = struct.pack("<6I", 0x2, 24, table, 1, table + 16, 8)
    return struct.pack("<8I", 0xFEEDFACF, processor, 0, kind, 2, size, 0, 0) + segment + names + text + bytes(16) + b"\0_name\0\0"


def library(*members: tuple[str, bytes], long: bool = True) -> bytes:
    data = b"!<arch>\n"
    for name, body in (("__.SYMDEF", bytes(8)), *members):
        if long:
            written = name.encode() + bytes(-len(name) % 8 + 8)
            name, body = f"#1/{len(written)}", written + body
        data += f"{name:<16}{0:<12}{501:<6}{20:<6}{100644:<8}{len(body):<10}`\n".encode() + body + b"\n" * (len(body) % 2)
    return data


class Case(unittest.TestCase):
    def setUp(self) -> None:
        self.folder = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.folder)
        version = f"\0OpenSSL {LOCK['version']} 1 Dec 2026\0".encode()
        self.gstreamer = [("libgstapp_a-app.o", compiled(b"odd")), ("libgstapp_a-app.o", compiled()), ("libnice_a-x.o", compiled())]
        self.crypto = [("cversion.o", compiled(version)), ("evp.o", compiled(b"\0../source/crypto/evp/evp_enc.c\0"))]
        self.ssl = [("ssl_lib.o", compiled(b"\0../source/ssl/ssl_lib.c\0"))]
        self.expected = 3
        self.lock = dict(LOCK)

    def write(self) -> None:
        for name, members in ((check.GSTREAMER, self.gstreamer), ("libcrypto.a", self.crypto), ("libssl.a", self.ssl)):
            (self.folder / name).write_bytes(library(*members))

    def assertOnly(self, *parts: str) -> None:
        self.write()
        problems = check.check(self.folder, self.expected, self.lock)
        self.assertEqual(len(problems), len(parts), problems)
        for part in parts:
            self.assertTrue(any(part in problem for problem in problems), f"{part!r} not in {problems}")


class Members(Case):
    def test_good(self) -> None:
        self.assertOnly()

    def test_names_in_the_header(self) -> None:
        short = library(("a.o", compiled(b"odd")), ("b.o", compiled()), long=False)
        self.assertEqual([name for name, _ in check.macho.members(short)], ["a.o", "b.o"])

    def test_another_number(self) -> None:
        for self.expected in (2, 4):
            with self.subTest(self.expected):
                self.assertOnly(f"libGStreamer.a: 3 members, not {self.expected}")

    def test_an_object_of_openssl_is_left(self) -> None:
        for name in ("libssl_a-ssl_lib.o", "libcrypto_a-evp_lib.o"):
            with self.subTest(name):
                self.gstreamer[1] = (name, compiled())
                self.assertOnly(f"libGStreamer.a: {name}: an object of OpenSSL's is left")

    def test_no_object(self) -> None:
        whole = compiled(b"text")
        for data, problem in (
            (b"BC\xc0\xde" + bytes(64), "no 64-bit Mach-O file"),
            (b"\xde\xc0\x17\x0b" + bytes(64), "no 64-bit Mach-O file"),
            (b"rust metadata", "no 64-bit Mach-O file"),
            (b"", "no 64-bit Mach-O file"),
            (b"\xca\xfe\xba\xbe" + bytes(64), "no 64-bit Mach-O file"),
            (compiled(processor=X86_64), "no object file for arm64"),
            (compiled(kind=6), "no object file for arm64"),
            (whole[:2], "no 64-bit Mach-O file"),
            (whole[:10], "cut off"),
            (whole[:50], "cut off"),
            (whole[:260], "cut off"),
            (whole[:-1], f"cut off: {len(whole) - 1} bytes of {len(whole)}"),
            (whole[:32] + bytes(len(whole) - 32), "a load command without a size"),
        ):
            for place in (self.gstreamer, self.crypto, self.ssl):
                with self.subTest(data[:12] + str(len(data)).encode()):
                    before = place[0]
                    place[0] = ("x.o", data)
                    self.write()
                    problems = check.member_problems(
                        self.folder / {3: check.GSTREAMER, 2: "libcrypto.a", 1: "libssl.a"}[len(place)]
                    )
                    self.assertEqual(len(problems), 1, problems)
                    self.assertIn(f"x.o: {problem}", problems[0])
                    place[0] = before

    def test_a_section_that_is_cut_off(self) -> None:
        """The segment and the names are whole, and one section claims more than the file has."""
        data = bytearray(compiled(b"text"))
        struct.pack_into("<Q", data, 32 + 72 + 40, 1 << 20)
        self.assertIn("cut off", check.macho.object_problem(bytes(data)))

    def test_a_damaged_library(self) -> None:
        good = library(*self.gstreamer)
        for data in (good[:-4], good[:80], good.replace(b"`\n", b"xx", 1), b"!<thin>\n" + good[8:], b"text", b"!<arch>\n#1/x"):
            with self.subTest(data[-10:]):
                with self.assertRaises(check.macho.NotMachO):
                    list(check.macho.members(data))

    def test_an_empty_library(self) -> None:
        self.ssl = []
        self.assertOnly("libssl.a: no members")


class OpenSsl(Case):
    def test_another_version(self) -> None:
        self.crypto[0] = ("cversion.o", compiled(b"\0OpenSSL 3.6.0 1 Dec 2026\0"))
        self.assertOnly(f"OpenSSL in libssl.a and libcrypto.a is 3.6.0, the lock has {LOCK['version']}")

    def test_two_folders(self) -> None:
        self.ssl.append(("d1_lib.o", compiled(b"\0ssl/d1_lib.c\0")))
        self.assertOnly("name source files in these folders, not in one: '', '../source/'")

    def test_no_folder(self) -> None:
        self.crypto[1:], self.ssl = [], [("ssl_lib.o", compiled())]
        self.assertOnly("name source files in these folders, not in one: none")

    def test_lock_below_its_lowest(self) -> None:
        self.lock["lowest"] = "99.0.0"
        self.assertOnly("is below its lowest")


class Main(Case):
    def test_one_library(self) -> None:
        self.gstreamer.append(("libssl_a-ssl_lib.o", compiled()))
        self.write()
        self.assertEqual(self.run_main(str(self.folder / check.GSTREAMER)), (0, ""))
        self.gstreamer.append(("libgstx_a-x.o", b"BC\xc0\xde"))
        self.write()
        status, err = self.run_main(str(self.folder / check.GSTREAMER))
        self.assertEqual((status, "libgstx_a-x.o: no 64-bit Mach-O file" in err), (1, True))

    def run_main(self, *arguments: str) -> tuple[int, str]:
        with contextlib.redirect_stderr(io.StringIO()) as err:
            return check.main(list(arguments)), err.getvalue()

    def test_main(self) -> None:
        self.write()
        self.assertEqual(self.run_main(str(self.folder), "3"), (0, ""))
        self.assertEqual(self.run_main(str(self.folder), "4")[0], 1)
        self.assertEqual(self.run_main(str(self.folder / "absent"), "3")[0], 1)
        self.assertEqual(self.run_main(str(self.folder))[0], 1)
        self.assertEqual(self.run_main()[0], 2)
        self.assertEqual(self.run_main(str(self.folder), "x")[0], 2)


if __name__ == "__main__":
    unittest.main()
