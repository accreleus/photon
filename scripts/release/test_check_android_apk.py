#!/usr/bin/env python3
"""Tests for scripts/release/check-android-apk.py: one good APK, and one made wrong on purpose for each case.

The APKs hold small ELF files made here, with the names, messages and tables that the check reads. The lock and the
lists are the repository's own, so a mistake in those fails here too.
"""
from __future__ import annotations

import bz2
import gzip
import hashlib
import importlib.util
import json
import lzma
import shutil
import struct
import sys
import tempfile
import unittest
import zipfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
sys.dont_write_bytecode = True


def load(name: str, path: Path):
    spec = importlib.util.spec_from_file_location(name, path)
    module = importlib.util.module_from_spec(spec)
    sys.modules[name] = module
    spec.loader.exec_module(module)
    return module


check = load("check_android_apk", ROOT / "scripts/release/check-android-apk.py")
link = load("link_gstreamer_android", ROOT / "scripts/build/link-gstreamer-android.py")
lists = check.lists

MEDIA = "lib/arm64-v8a/libgstreamer_android.so"
OWN = "lib/arm64-v8a/libphoton_android.so"
RECORD = check.ASSETS + lists.BUILD_RECORD


def elf(needed=(), soname=None, defined=(), undefined=(), text=b"", align=16384) -> bytes:
    """A library with a program header, a table of dynamic symbols and a dynamic section, and no code."""
    strings = bytearray(b"\0")

    def string(name: str) -> int:
        strings.extend(name.encode() + b"\0")
        return len(strings) - len(name) - 1

    symbols = bytes(24)
    for names, section in ((defined, 1), (undefined, 0)):
        for name in names:
            symbols += struct.pack("<IBBHQQ", string(name), 0x12, 0, section, 0, 0)
    entries = [(1, string(name)) for name in needed] + ([(14, string(soname))] if soname else []) + [(0, 0)]
    dynamic = b"".join(struct.pack("<QQ", *entry) for entry in entries)
    parts, at, body = [], 64 + 56, b""
    for kind, data, linked, size in ((11, symbols, 2, 24), (3, bytes(strings), 0, 0), (6, dynamic, 2, 16), (1, text, 0, 0)):
        parts.append(struct.pack("<IIQQQQIIQQ", 0, kind, 0, 0, at + len(body), len(data), linked, 0, 1, size))
        body += data
    header = b"\x7fELF\x02\x01\x01".ljust(16, b"\0") + struct.pack(
        "<HHIQQQIHHHHHH", 3, 183, 1, 0, 64, at + len(body), 0, 64, 56, 1, 64, 5, 0
    )
    load_header = struct.pack("<IIQQQQQQ", 1, 5, 0, 0, 0, at, at, align)
    return header + load_header + body + bytes(64) + b"".join(parts)


class Case(unittest.TestCase):
    def setUp(self) -> None:
        self.folder = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.folder)
        self.records = self.folder / "records"
        self.records.mkdir()
        for name in check.RECORD_FILES:
            shutil.copy(lists.RECORDS / name, self.records)
        # As it will read once nothing is missing any more.
        record = self.records / "gstreamer-android.md"
        record.write_text(record.read_text().partition("\n## What is missing")[0] + "\n")
        self.texts = self.folder / "texts"
        shutil.copytree(check.TEXTS, self.texts)
        if not (self.texts / "SOURCE-NOTICES.txt").exists():
            (self.texts / "SOURCE-NOTICES.txt").write_text("the notices\n")
        self.lock, self.archives = lists.lock(), lists.archives()
        self.media = {
            "needed": self.lock["library"]["needed"],
            "soname": "libgstreamer_android.so",
            "defined": ["gst_init", "g_free", *self.registrations()],
            "text": self.openssl("3.5.10 1 Dec 2026") + b"\0".join(lists.MARKS.values()) + b"\0",
        }
        self.own = {
            "needed": ["libc.so", "libgstreamer_android.so"],
            "defined": ["ANativeActivity_onCreate"],
            "undefined": ["gst_init", "g_free"],
        }
        self.files: dict[str, bytes | None] = {}
        self.record: dict = {}

    @staticmethod
    def openssl(version: str) -> bytes:
        return f"OpenSSL {version}\0".encode()

    def registrations(self) -> list[str]:
        whole = [a for a in self.archives if a.kind == "plugin" and a.link != "elements"]
        return [f"gst_plugin_{lists.plugin(archive.name)}_register" for archive in whole]

    def build(self) -> Path:
        media = elf(**self.media)
        record = {
            "library": {"name": "libgstreamer_android.so", "sha256": hashlib.sha256(media).hexdigest()},
            "gstreamer": {key: self.lock["gstreamer"][key] for key in ("version", "sha256")},
            "openssl": lists.openssl_made(self.lock),
            "ndk": lists.setting("ANDROID_NDK"),
            "api": int(lists.setting("ANDROID_API")),
            "elements": self.lock["library"]["elements"],
            "archives": {a.file: "0" * 64 if a.sha256 == "built" else a.sha256 for a in self.archives},
        } | self.record
        files = {
            "classes.dex": b"dex\n035\0Ldev/gpui/mobile/GpuiActivity;",
            MEDIA: media,
            OWN: elf(**self.own),
            RECORD: json.dumps(record).encode(),
        }
        for path in (*(self.records / name for name in check.RECORD_FILES), *self.texts.iterdir()):
            files[check.ASSETS + path.name] = path.read_bytes()
        files |= self.files
        apk = self.folder / "app.apk"
        with zipfile.ZipFile(apk, "w") as archive:
            for name, data in files.items():
                if data is None:
                    continue
                info = zipfile.ZipInfo(name)
                if name.endswith(".so"):  # as zipalign does: the extra field pads up to the page
                    start = archive.fp.tell() + 30 + len(name)
                    info.extra = struct.pack("<HH", 0xD935, pad := (-start - 4) % 16384) + bytes(pad)
                archive.writestr(info, data)
        return apk

    def problems(self) -> list[str]:
        return check.check(self.build(), self.records, self.texts)

    def assertOnly(self, *parts: str) -> None:
        """Exactly these problems, in any order: a case that trips another check too is not a good case."""
        problems = self.problems()
        self.assertEqual(len(problems), len(parts), problems)
        for part in parts:
            self.assertTrue(any(part in problem for problem in problems), f"{part!r} not in {problems}")

    def edit(self, path: Path, old: str, new: str) -> None:
        text = path.read_text()
        self.assertIn(old, text)
        path.write_text(text.replace(old, new, 1))


class Good(Case):
    def test_passes(self) -> None:
        self.assertEqual(self.problems(), [])


class NativeLibraries(Case):
    def test_missing_library(self) -> None:
        self.files[MEDIA] = None
        self.assertOnly("libgstreamer_android.so: missing")

    def test_extra_library(self) -> None:
        self.files["lib/arm64-v8a/libc++_shared.so"] = elf()
        self.assertOnly("libc++_shared.so: a native library that the lock does not list")

    def test_library_hidden_as_an_asset(self) -> None:
        for data in (elf(), b"\1" + elf()):
            self.files["assets/data.bin"] = data
            self.assertOnly("assets/data.bin: a native library")

    def test_the_four_letters_alone_are_no_library(self) -> None:
        self.files["assets/font.ttf"] = b"\0\1\x7fELF\x93 and so on"
        self.assertEqual(self.problems(), [])

    def test_packed_file_as_an_asset(self) -> None:
        starts = (b"PK\3\4", gzip.compress(b"a"), lzma.compress(b"a"), bz2.compress(b"a"), b"\x28\xb5\x2f\xfd")
        for data in starts:
            with self.subTest(data[:4]):
                self.files["assets/more.bin"] = data + b" and so on"
                self.assertOnly("assets/more.bin: an archive in the APK")

    def test_another_processor(self) -> None:
        self.files["lib/x86_64/libphoton_android.so"] = elf()
        self.assertOnly("lib/x86_64/libphoton_android.so")

    def test_not_aligned_in_the_apk(self) -> None:
        apk = self.build()
        with zipfile.ZipFile(apk) as archive:
            files = {name: archive.read(name) for name in archive.namelist()}
        with zipfile.ZipFile(apk, "w") as archive:
            for name, data in files.items():
                archive.writestr(name, data)
        problems = check.check(apk, self.records, self.texts)
        self.assertEqual(len(problems), 2, problems)
        self.assertIn("must lie uncompressed", problems[0])

    def test_file_name_twice(self) -> None:
        apk = self.build()
        with self.assertWarns(UserWarning), zipfile.ZipFile(apk, "a") as archive:
            archive.writestr("classes.dex", b"dex\n035\0")
        self.assertEqual(check.check(apk, self.records, self.texts), ["the APK holds a file name twice"])


class MediaLibrary(Case):
    def test_plugin_that_is_not_listed(self) -> None:
        # mpegpsmux says it is LGPL and compiles a header under the GPL: only a list of names stops it.
        self.media["defined"].append("gst_plugin_mpegpsmux_register")
        self.assertOnly("plugin mpegpsmux: in the library, but not on the list")

    def test_listed_plugin_is_absent(self) -> None:
        self.media["defined"].remove("gst_plugin_opus_register")
        self.assertOnly("plugin opus: on the list, but not in the library")

    def test_another_openssl(self) -> None:
        for version in ("3.5.9 29 Sep 2026", "3.5.10-dev ", "3.6.0 1 Oct 2025", "4.0.0 14 Apr 2026", "1.1.1w 11 Sep 2023"):
            with self.subTest(version):
                self.media["text"] = self.media["text"].partition(b"\0")[2]
                self.media["text"] = self.openssl(version) + self.media["text"]
                self.assertOnly(f"OpenSSL in the library is {version.split()[0]}, the lock has 3.5.10")

    def test_two_openssl(self) -> None:
        for version in ("3.4.8 29 Sep 2026", "1.0.2u  20 Dec 2019", "3.5.9-dev "):
            with self.subTest(version):
                before = self.media["text"]
                self.media["text"] = before + self.openssl(version)
                self.assertOnly("OpenSSL in the library is")
                self.media["text"] = before

    def test_no_openssl_version(self) -> None:
        self.media["text"] = self.media["text"].partition(b"\0")[2]
        self.assertOnly("OpenSSL in the library is no version")

    def test_text_of_a_listed_library_is_absent(self) -> None:
        self.media["text"] = self.media["text"].replace(lists.MARKS["nice"], b"")
        self.assertOnly("nice: its text is not in the library")

    def test_elements_that_the_lock_does_not_name(self) -> None:
        before = self.media["text"]
        for name, text in lists.LEFT_OUT.items():
            with self.subTest(name):
                self.media["text"] = before + text + b"\0"
                self.assertOnly(f"{name}: the library has elements of it that the lock does not name")

    def test_all_of_a_plugin_that_is_taken_in_part(self) -> None:
        self.media["defined"].append("gst_plugin_rtp_register")
        self.assertOnly("plugin rtp: in the library, but not on the list")

    def test_gnutls_and_its_libraries(self) -> None:
        for word in (b"gnutls_init", b"nettle-3", b"GNU MP: Cannot allocate", b"p11-kit: ", b"LIBTASN1 ERROR", b"libunistring"):
            with self.subTest(word):
                before = self.media["text"]
                self.media["text"] = before + word + b"\0"
                self.assertOnly("GnuTLS and its libraries are not on the list")
                self.media["text"] = before

    def test_locked_openssl_below_the_lowest(self) -> None:
        self.edit(self.records / lists.OPENSSL_LOCK, '"lowest": "3.5.10"', '"lowest": "3.5.11"')
        self.assertOnly("the lock's OpenSSL 3.5.10 is below its lowest, 3.5.11")

    def test_small_pages(self) -> None:
        self.media["align"] = 4096
        self.assertOnly("not aligned for pages of 16384")

    def test_needs_more(self) -> None:
        self.media["needed"] = [*self.media["needed"], "libc++_shared.so"]
        self.assertOnly("libgstreamer_android.so needs")

    def test_other_soname(self) -> None:
        self.media["soname"] = "libgstreamer.so"
        self.assertOnly("calls itself libgstreamer.so")

    def test_hooks_of_java(self) -> None:
        self.media["defined"] += ["JNI_OnLoad", "JNI_OnUnload"]
        self.assertOnly("exports JNI_OnLoad, JNI_OnUnload")

    def test_not_a_library(self) -> None:
        self.files[MEDIA] = b"\x7fELF nothing"
        self.assertOnly("not the library of the build record", "not a 64-bit")


class BuildRecord(Case):
    def test_missing(self) -> None:
        self.files[RECORD] = None
        self.assertOnly("build-record.json: missing")

    def test_unreadable(self) -> None:
        for text in (b"{", b"[]", b"{}", b'{"library": {}, "archives": []}'):
            with self.subTest(text):
                self.files[RECORD] = text
                self.assertOnly("build-record.json: cannot be read")

    def test_another_library(self) -> None:
        self.record["library"] = {"name": "libgstreamer_android.so", "sha256": "1" * 64}
        self.assertOnly("not the library of the build record")

    def test_another_gstreamer(self) -> None:
        self.record["gstreamer"] = {"version": "1.28.6", "sha256": "1" * 64}
        self.assertOnly("gstreamer is {'version': '1.28.6'")

    def test_openssl_made_in_another_way(self) -> None:
        lock = self.lock["openssl"]
        made = {"version": lock["version"], "sha256": lock["sha256"], "options": lock["options"], "target": "android-arm64"}
        self.record["openssl"] = made
        self.assertEqual(self.problems(), [])
        for wrong in ({"version": "3.5.9"}, {"sha256": "1" * 64}, {"options": []}, {"target": "ios-arm64"}):
            with self.subTest(wrong):
                self.record["openssl"] = made | wrong
                self.assertOnly("openssl is")

    def test_another_ndk_or_api_level_or_other_elements(self) -> None:
        for part, value in (("ndk", "27.2.12479018"), ("api", 24), ("elements", ["rtph264depay"])):
            with self.subTest(part):
                self.record = {part: value}
                self.assertOnly(f"{part} is {value}, wanted is")

    def archives_with(self, **changes: str | None) -> dict[str, str]:
        sums = {a.file: "0" * 64 if a.sha256 == "built" else a.sha256 for a in self.archives}
        for name, value in changes.items():
            file = next((a.file for a in self.archives if a.name == name), f"gstreamer/lib/lib{name}.a")
            sums[file] = value
        return {file: value for file, value in sums.items() if value}

    def test_archive_that_is_not_listed(self) -> None:
        self.record["archives"] = self.archives_with(x264="1" * 64)
        self.assertOnly("libx264.a: linked, but not on the list")

    def test_archive_that_is_absent(self) -> None:
        self.record["archives"] = self.archives_with(srtp2=None)
        self.assertOnly("libsrtp2.a: on the list, but not linked")

    def test_archive_with_another_hash(self) -> None:
        self.record["archives"] = self.archives_with(nice="1" * 64)
        self.assertOnly("libnice.a: SHA-256 1111")


class OwnLibrary(Case):
    def test_does_not_load_the_media_library(self) -> None:
        self.own["needed"] = ["libc.so"]
        self.assertOnly("does not load libgstreamer_android.so")

    def test_needs_a_library_that_is_not_in_the_apk(self) -> None:
        self.own["needed"].append("libc++_shared.so")
        self.assertOnly("libphoton_android.so needs libc++_shared.so")

    def test_every_lgpl_archive_has_a_text_of_its_own(self) -> None:
        lgpl = {archive.name for archive in self.archives if "LGPL" in archive.licence}
        self.assertEqual(lgpl - lists.WITHOUT_MARK, set(lists.MARKS))
        self.assertEqual(len(set(lists.MARKS.values())), len(lists.MARKS))

    def test_defines_a_gstreamer_function(self) -> None:
        self.own["defined"].append("gst_element_factory_make")
        self.assertOnly("defines gst_element_factory_make")

    def test_contains_each_part_without_its_names(self) -> None:
        for part, mark in lists.MARKS.items():
            with self.subTest(part):
                self.own["text"] = b"\0" + mark + b"\0"
                self.assertOnly(f"contains {part}")

    def test_another_openssl(self) -> None:
        # What `openssl-sys` would bring. Another program's name for itself, as in a comment, is no version.
        self.own["text"] = b"\0CRYPTOGAMS by <appro@openssl.org>\0OpenSSL error\0"
        self.assertEqual(self.problems(), [])
        self.own["text"] += self.openssl("3.4.1 11 Feb 2025")
        self.assertOnly("libphoton_android.so contains OpenSSL 3.4.1")

    def test_openssl_that_names_no_version(self) -> None:
        # As the linker leaves it when nothing calls OpenSSL_version.
        self.own["text"] = b"\0SSL routines\0"
        self.assertOnly("libphoton_android.so contains OpenSSL that names no version")

    def test_the_locked_openssl_a_second_time(self) -> None:
        self.own["text"] = self.openssl("3.5.10 1 Dec 2026")
        self.assertOnly("libphoton_android.so contains OpenSSL 3.5.10")

    def test_gnutls(self) -> None:
        # Rust puts its texts side by side: "Cert" and "ASN1" are no libtasn1.
        self.own["text"] = b"\0a CertASN1 value\0"
        self.assertEqual(self.problems(), [])
        self.own["text"] = b"\0gnutls_init\0"
        self.assertOnly("libphoton_android.so names gnutls")

    def test_small_pages(self) -> None:
        self.own["align"] = 4096
        self.assertOnly("libphoton_android.so is not aligned for pages of 16384")

    def test_java_code(self) -> None:
        for name in ("classes2.dex", "assets/code.bin"):
            with self.subTest(name):
                self.files = {name: b"dex\n035\0Lorg/freedesktop/gstreamer/GStreamer;"}
                self.assertOnly(f"{name}: holds GStreamer's Java code")


class Texts(Case):
    def test_missing_text(self) -> None:
        self.files[check.ASSETS + "openssl-LICENSE.txt"] = None
        self.assertOnly("openssl-LICENSE.txt: missing")

    def test_empty_text(self) -> None:
        (self.texts / "SOURCE-NOTICES.txt").write_text("\n")
        self.assertOnly("SOURCE-NOTICES.txt: empty")

    def test_record_with_a_list_of_what_is_missing(self) -> None:
        shutil.copy(lists.RECORDS / "gstreamer-android.md", self.records)
        self.assertOnly("still has a list of what is missing")

    def test_changed_text(self) -> None:
        self.files[check.ASSETS + "opus-COPYING"] = b"another text"
        self.assertOnly("opus-COPYING: not the repository's text")

    def test_unknown_text(self) -> None:
        self.files[check.ASSETS + "x264-COPYING"] = b"GPL"
        self.assertOnly("x264-COPYING: not in the repository")

    def test_any_text_that_is_lost_in_the_repository(self) -> None:
        # Also one of several for the same package.
        for name in self.lock["texts"]:
            with self.subTest(name):
                kept = (self.texts / name).read_bytes()
                (self.texts / name).unlink()
                self.assertOnly(f"packaging/licenses/gstreamer-android/{name}: missing")
                (self.texts / name).write_bytes(kept)

    def test_text_that_is_changed_in_the_repository(self) -> None:
        self.edit(self.texts / "libnice-COPYING.MPL", "MOZILLA PUBLIC LICENSE", "A LICENSE")
        self.assertOnly("libnice-COPYING.MPL: not the text that the lock names")

    def test_text_that_the_lock_does_not_name(self) -> None:
        (self.texts / "x264-COPYING").write_text("GPL")
        self.assertOnly("x264-COPYING: not the text that the lock names")

    def test_package_without_a_text_in_the_lock(self) -> None:
        text = (self.records / lists.LOCK).read_text()
        (self.records / lists.LOCK).write_text(text.replace('"zlib-LICENSE"', '"zlb-LICENSE"'))
        (self.texts / "zlib-LICENSE").rename(self.texts / "zlb-LICENSE")
        self.assertOnly("zlib: the lock names no licence text")

    def test_the_finders_own_file_is_no_text(self) -> None:
        apk = self.build()
        (self.texts / ".DS_Store").write_bytes(b"\0")
        self.assertEqual(check.check(apk, self.records, self.texts), [])

    def test_no_source_notices_in_the_repository(self) -> None:
        (self.texts / "SOURCE-NOTICES.txt").unlink()
        self.assertOnly("SOURCE-NOTICES.txt: missing")

    def test_missing_list(self) -> None:
        self.files[check.ASSETS + lists.PACKAGES] = None
        self.assertOnly("gstreamer-android-runtime.tsv: missing")

    def test_notice_without_the_source(self) -> None:
        self.edit(self.texts / "NOTICE.txt", check.REPOSITORY, "https://example.com")
        self.assertOnly("does not point to the source")

    def test_notice_without_the_statement(self) -> None:
        self.edit(self.texts / "NOTICE.txt", "Lesser General Public License", "licence")
        self.assertOnly("does not say which library is under the LGPL")

    def test_notice_without_a_package(self) -> None:
        for package in ("gstreamer 1.28.10", "openssl 3.5.10"):
            with self.subTest(package):
                self.edit(self.texts / "NOTICE.txt", f"  {package}\n", "")
                self.assertOnly(f"does not name {package}")
                shutil.copy(check.TEXTS / "NOTICE.txt", self.texts)


class Lists(Case):
    table = property(lambda self: self.records / lists.LIBRARIES)

    def refused(self, part: str) -> None:
        with self.assertRaisesRegex(ValueError, part):
            self.problems()

    def test_gpl_is_allowed_by_name_and_in_the_known_words_only(self) -> None:
        text = self.table.read_text()
        nice = next(line for line in text.splitlines() if line.startswith("library\tnice\t"))
        bison = "GPL-3.0-or-later WITH Bison-exception-2.2"
        wrong = [
            ("GPL with the Bison exception", "GPL without a choice"),
            ("\tGPL with the Bison exception", "\tnone"),
            (bison, "AGPL-3.0-or-later"),
            (bison, "GPL-3.0-or-later"),
            (bison, f"{bison} AND GPL-2.0-only"),
            (nice, nice.replace("BSD-3-Clause\tnone", "GPL-2.0-only\tGPL as one of two choices")),
            (nice, nice.replace("BSD-3-Clause\tnone", f"{bison}\tGPL with the Bison exception")),
            (nice, nice.replace("BSD-3-Clause", "GPL")),
            (nice, nice.replace("BSD-3-Clause", "gpl-3.0-only")),
            (nice, nice.replace("BSD-3-Clause", "SSPL-1.0")),
        ]
        for old, new in wrong:
            with self.subTest(new[-70:]):
                self.assertNotEqual(old, new)
                self.edit(self.table, old, new)
                self.refused("is not allowed")
                self.table.write_text(text)

    def test_name_twice(self) -> None:
        crypto = next(line for line in self.table.read_text().splitlines() if "\tcrypto\t" in line)
        self.table.write_text(f"{self.table.read_text()}{crypto.replace('libcrypto.a', 'other.a')}\n")
        self.refused("listed twice")

    def test_row_with_a_column_missing(self) -> None:
        self.edit(self.table, "\tnone\n", "\n")
        self.refused("8 columns expected")

    def test_package_without_a_source(self) -> None:
        table = self.records / lists.PACKAGES
        lines = table.read_text().splitlines(keepends=True)
        table.write_text("".join(line for line in lines if not line.startswith("zlib\t")))
        self.assertOnly("zlib: linked, but")

    def test_lock_and_table_disagree(self) -> None:
        self.edit(self.records / lists.PACKAGES, self.lock["openssl"]["sha256"], "1" * 64)
        self.assertOnly("different OpenSSL sources")


class Link(unittest.TestCase):
    """The parts of the link script that need no NDK."""

    def setUp(self) -> None:
        self.archives, self.lock = lists.archives(), lists.lock()
        self.deps, self.ndk = Path("/deps"), Path("/ndk")
        self.paths = {str(self.deps / archive.file) for archive in self.archives}

    def test_every_plugin_or_its_elements_are_registered(self) -> None:
        text = link.registration(self.archives, self.lock)
        for macro in ("DECLARE", "REGISTER"):
            self.assertEqual(text.count(f"GST_PLUGIN_STATIC_{macro}("), 12)
        self.assertEqual({a.name for a in self.archives if a.link == "elements"}, set(lists.LEFT_OUT))
        self.assertIn("GST_PLUGIN_STATIC_REGISTER(coreelements);", text)
        self.assertNotIn("GST_PLUGIN_STATIC_REGISTER(rtp);", text)
        for element in self.lock["library"]["elements"]:
            self.assertIn(f"GST_ELEMENT_REGISTER_DECLARE({element});", text)
            self.assertIn(f"GST_ELEMENT_REGISTER({element}, plugin);", text)

    def test_reads_the_linkers_map(self) -> None:
        text = (
            "     100      100       10     4         /deps/gstreamer/lib/libnice.a(agent.c.o):(.text.x)\n"
            "     110      110       10     4         /deps/library/plugins.o:(.text)\n"
            "   1a2b0    1a2b0       10     1         /my work (new)/lib/libz.a(crc32.c.o):(.rodata)\n"
            "   1a2b0    1a2b0        0     1                 a_symbol.a(\n"
        )
        self.assertEqual(link.taken(text), {"/deps/gstreamer/lib/libnice.a", "/my work (new)/lib/libz.a"})

    def test_the_list_and_the_compiler_runtime_pass(self) -> None:
        self.compare(self.paths | {f"/ndk/lib/{link.COMPILER_RUNTIME}"})

    def compare(self, took: set[str]) -> None:
        link.compare(took, self.deps, self.ndk, self.archives)

    def test_another_ndk_is_refused(self) -> None:
        with tempfile.TemporaryDirectory() as folder:
            home = Path(folder)
            self.assertIn("is NDK unknown", link.ndk_problem(home, "29.0.14206865"))
            for have, problem in (("27.2.12479018", True), ("29.0.142068650", True), ("29.0.14206865", False)):
                (home / "source.properties").write_text(f"Pkg.Desc = Android NDK\nPkg.Revision = {have}\n")
                self.assertEqual(link.ndk_problem(home, "29.0.14206865") is not None, problem, have)

    def test_an_unlisted_archive_is_refused(self) -> None:
        # The second has a listed name in another folder, the third the compiler's.
        for path in ("/deps/gstreamer/lib/libgstmpegpsmux.a", "/elsewhere/libz.a", f"/deps/{link.COMPILER_RUNTIME}"):
            with self.subTest(path), self.assertRaisesRegex(link.Refused, f"not listed: {path}"):
                self.compare(self.paths | {path})

    def test_an_idle_archive_is_refused(self) -> None:
        with self.assertRaisesRegex(link.Refused, "nothing of it was linked: /deps/gstreamer/lib/libz.a"):
            self.compare(self.paths - {"/deps/gstreamer/lib/libz.a"})

    def test_inputs_are_compared_with_the_list(self) -> None:
        with tempfile.TemporaryDirectory() as folder:
            deps = Path(folder)
            archive = lists.Archive("library", "a", "p", "gstreamer/lib/liba.a", hashlib.sha256(b"a").hexdigest(), "used", "MIT", "none")
            built = lists.Archive("library", "ssl", "openssl", "openssl/lib/libssl.a", "built", "used", "Apache-2.0", "none")
            for item, data in ((archive, b"a"), (built, b"ssl")):
                (deps / item.file).parent.mkdir(parents=True)
                (deps / item.file).write_bytes(data)
            openssl = {
                "version": self.lock["openssl"]["version"],
                "source_sha256": self.lock["openssl"]["sha256"],
                "options": self.lock["openssl"]["options"],
                "target": "android-arm64",
                "lowest_system": "28",
                "toolkit": "NDK 29.0",
                "archives": {"libssl.a": hashlib.sha256(b"ssl").hexdigest()},
            }
            self.assertEqual(len(link.checked([archive, built], deps, openssl, self.lock, "28", "29.0")), 2)
            for wrong, part in (
                ({"version": "3.5.9"}, "locked source"),
                ({"options": []}, "other options"),
                ({"options": None, "version": None}, "locked source"),
                ({"target": "ios-arm64"}, "not for android-arm64"),
                ({"lowest_system": "24"}, "from API 28 on"),
                ({"toolkit": "NDK 27.2"}, "not made with NDK 29.0"),
            ):
                with self.assertRaisesRegex(link.Refused, part):
                    link.checked([archive, built], deps, openssl | wrong, self.lock, "28", "29.0")
            for item in (archive, built):
                kept = (deps / item.file).read_bytes()
                (deps / item.file).write_bytes(b"changed")
                with self.assertRaisesRegex(link.Refused, "not the listed file"):
                    link.checked([archive, built], deps, openssl, self.lock, "28", "29.0")
                (deps / item.file).write_bytes(kept)


if __name__ == "__main__":
    unittest.main()
