#!/usr/bin/env python3
"""Tests for scripts/release/check-android-apk.py: one good APK, and one made wrong on purpose for each case.

The APKs hold small ELF files made here, with the names, messages and tables that the check reads. The lock and the
lists are the repository's own, so a mistake in those fails here too.
"""
from __future__ import annotations

import hashlib
import importlib.util
import json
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
        for name in (lists.LOCK, *check.RECORD_FILES):
            shutil.copy(lists.RECORDS / name, self.records)
        self.texts = self.folder / "texts"
        shutil.copytree(check.TEXTS, self.texts)
        if not (self.texts / "SOURCE-NOTICES.txt").exists():
            (self.texts / "SOURCE-NOTICES.txt").write_text("the notices\n")
        self.lock, self.archives = lists.lock(), lists.archives()
        self.media = {
            "needed": self.lock["library"]["needed"],
            "soname": "libgstreamer_android.so",
            "defined": ["gst_init", "g_free", *self.registrations()],
            "text": b"OpenSSL 3.5.10 1 Dec 2026\0",
        }
        self.own = {
            "needed": ["libc.so", "libgstreamer_android.so"],
            "defined": ["ANativeActivity_onCreate"],
            "undefined": ["gst_init", "g_free"],
        }
        self.files: dict[str, bytes | None] = {}
        self.record: dict = {}

    def registrations(self) -> list[str]:
        return [f"gst_plugin_{lists.plugin(a.name)}_register" for a in self.archives if a.kind == "plugin"]

    def build(self) -> Path:
        media = elf(**self.media)
        record = {
            "library": {"name": "libgstreamer_android.so", "sha256": hashlib.sha256(media).hexdigest()},
            "gstreamer": {key: self.lock["gstreamer"][key] for key in ("version", "sha256")},
            "openssl": {key: self.lock["openssl"][key] for key in ("version", "sha256")},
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

    def test_newer_openssl_than_the_lowest_passes(self) -> None:
        self.media["text"] = b"OpenSSL 3.5.11 26 Jan 2027\0"
        self.assertEqual(self.problems(), [])


class NativeLibraries(Case):
    def test_missing_library(self) -> None:
        self.files[MEDIA] = None
        self.assertOnly("libgstreamer_android.so: missing")

    def test_extra_library(self) -> None:
        self.files["lib/arm64-v8a/libc++_shared.so"] = elf()
        self.assertOnly("libc++_shared.so: a native library that the lock does not list")

    def test_library_hidden_as_an_asset(self) -> None:
        self.files["assets/data.bin"] = elf()
        self.assertOnly("assets/data.bin: a native library")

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

    def test_old_openssl(self) -> None:
        self.media["text"] = b"OpenSSL 3.5.9 29 Sep 2026\0"
        self.assertOnly("OpenSSL in the library is 3.5.9, the lock's lowest is 3.5.10")

    def test_two_openssl(self) -> None:
        self.media["text"] += b"OpenSSL 3.4.8 29 Sep 2026\0"
        self.assertOnly("OpenSSL in the library is 3.4.8")

    def test_no_openssl_version(self) -> None:
        self.media["text"] = b""
        self.assertOnly("the library names no OpenSSL version")

    def test_gnutls_and_its_libraries(self) -> None:
        for word in (b"gnutls_init", b"nettle-3", b"GNU MP: Cannot allocate", b"p11-kit: ", b"LIBTASN1 ERROR", b"libunistring"):
            with self.subTest(word):
                self.media["text"] = b"OpenSSL 3.5.10 1 Dec 2026\0" + word + b"\0"
                self.assertOnly("GnuTLS and its libraries are not on the list")

    def test_lowest_version_is_the_locks(self) -> None:
        self.edit(self.records / lists.LOCK, '"lowest": "3.5.10"', '"lowest": "3.5.11"')
        self.assertOnly("the lock's lowest is 3.5.11")

    def test_small_pages(self) -> None:
        self.media["align"] = 4096
        self.assertOnly("not aligned for pages of 16384")

    def test_needs_more(self) -> None:
        self.media["needed"] = [*self.media["needed"], "libc++_shared.so"]
        self.assertOnly("needs libc++_shared.so")

    def test_other_soname(self) -> None:
        self.media["soname"] = "libgstreamer.so"
        self.assertOnly("calls itself libgstreamer.so")

    def test_jni_on_load(self) -> None:
        self.media["defined"].append("JNI_OnLoad")
        self.assertOnly("exports JNI_OnLoad")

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

    def test_openssl_from_another_source(self) -> None:
        self.record["openssl"] = {"version": "3.5.10", "sha256": "1" * 64}
        self.assertOnly("openssl is")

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

    def test_defines_a_gstreamer_function(self) -> None:
        self.own["defined"].append("gst_element_factory_make")
        self.assertOnly("defines gst_element_factory_make")

    def test_contains_each_part_without_its_names(self) -> None:
        for part, mark in check.MARKS.items():
            with self.subTest(part):
                self.own["text"] = b"\0" + mark + b"\0"
                self.assertOnly(f"contains {part}")

    def test_java_code(self) -> None:
        self.files["classes2.dex"] = b"dex\n035\0Lorg/freedesktop/gstreamer/GStreamer;"
        self.assertOnly("classes2.dex: holds GStreamer's Java code")


class Texts(Case):
    def test_missing_text(self) -> None:
        self.files[check.ASSETS + "openssl-LICENSE.txt"] = None
        self.assertOnly("openssl-LICENSE.txt: missing")

    def test_changed_text(self) -> None:
        self.files[check.ASSETS + "opus-COPYING"] = b"another text"
        self.assertOnly("opus-COPYING: not the repository's text")

    def test_unknown_text(self) -> None:
        self.files[check.ASSETS + "x264-COPYING"] = b"GPL"
        self.assertOnly("x264-COPYING: not in the repository")

    def test_package_without_a_text_in_the_repository(self) -> None:
        (self.texts / "gstreamer-COPYING").unlink()
        self.assertOnly("gstreamer: no licence text")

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
        self.edit(self.texts / "NOTICE.txt", "  gstreamer 1.28.10\n", "")
        self.assertOnly("does not name gstreamer 1.28.10")


class Lists(Case):
    table = property(lambda self: self.records / lists.LIBRARIES)

    def refused(self, part: str) -> None:
        with self.assertRaisesRegex(ValueError, part):
            self.problems()

    def test_gpl_without_a_choice(self) -> None:
        self.edit(self.table, "GPL with the Bison exception", "GPL without a choice")
        self.refused("GPL without a choice")

    def test_gpl_without_a_class(self) -> None:
        self.edit(self.table, "\tGPL with the Bison exception", "\tnone")
        self.refused("without a class")

    def test_agpl(self) -> None:
        self.edit(self.table, "GPL-3.0-or-later WITH Bison-exception-2.2", "AGPL-3.0-or-later")
        self.refused("AGPL-3.0-or-later")

    def test_row_with_a_column_missing(self) -> None:
        self.edit(self.table, "\tnone\n", "\n")
        self.refused("8 columns expected")

    def test_package_without_a_source(self) -> None:
        table = self.records / lists.PACKAGES
        lines = table.read_text().splitlines(keepends=True)
        table.write_text("".join(line for line in lines if not line.startswith("zlib\t")))
        self.assertOnly("zlib: linked, but")

    def test_lock_and_table_disagree(self) -> None:
        self.edit(self.records / lists.PACKAGES, "openssl\t3.5.10", "openssl\t3.5.9")
        self.assertOnly("different OpenSSL sources")


class Link(unittest.TestCase):
    """The parts of the link script that need no NDK."""

    def setUp(self) -> None:
        self.archives, self.lock = lists.archives(), lists.lock()
        self.names = {Path(archive.file).name for archive in self.archives}

    def test_every_plugin_is_registered(self) -> None:
        text = link.registration(self.archives)
        for macro in ("DECLARE", "REGISTER"):
            self.assertEqual(text.count(f"GST_PLUGIN_STATIC_{macro}("), 14)
        self.assertIn("GST_PLUGIN_STATIC_REGISTER(coreelements);", text)

    def test_reads_the_linkers_map(self) -> None:
        text = (
            "     100      100       10     4         /deps/gstreamer/lib/libnice.a(agent.c.o):(.text.x)\n"
            "     110      110       10     4         /deps/library/plugins.o:(.text)\n"
        )
        self.assertEqual(link.taken(text), {"libnice.a"})

    def test_the_list_and_the_compiler_runtime_pass(self) -> None:
        link.compare(self.names | {link.COMPILER_RUNTIME}, self.archives)

    def test_an_unlisted_archive_is_refused(self) -> None:
        with self.assertRaisesRegex(link.Refused, "not listed: libgstmpegpsmux.a"):
            link.compare(self.names | {"libgstmpegpsmux.a"}, self.archives)

    def test_an_idle_archive_is_refused(self) -> None:
        with self.assertRaisesRegex(link.Refused, "nothing of it was linked: libz.a"):
            link.compare(self.names - {"libz.a"}, self.archives)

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
                "archives": {"libssl.a": hashlib.sha256(b"ssl").hexdigest()},
            }
            self.assertEqual(len(link.checked([archive, built], deps, openssl, self.lock)), 2)
            for wrong, part in (({"version": "3.5.9"}, "locked source"), ({"options": []}, "other options")):
                with self.assertRaisesRegex(link.Refused, part):
                    link.checked([archive, built], deps, openssl | wrong, self.lock)
            for item in (archive, built):
                kept = (deps / item.file).read_bytes()
                (deps / item.file).write_bytes(b"changed")
                with self.assertRaisesRegex(link.Refused, "not the listed file"):
                    link.checked([archive, built], deps, openssl, self.lock)
                (deps / item.file).write_bytes(kept)


if __name__ == "__main__":
    unittest.main()
