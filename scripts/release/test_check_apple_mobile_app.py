#!/usr/bin/env python3
"""Tests for scripts/release/check-apple-mobile-app.py: good apps, and one made wrong on purpose for each case.

The apps hold small Mach-O files made here: a header, the command that names the platform, and the texts that the check
reads. The lock is the repository's own.
"""
from __future__ import annotations

import contextlib
import importlib.util
import io
import os
import plistlib
import shutil
import struct
import sys
import tempfile
import unittest
import unittest.mock
import warnings
import zipfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
sys.dont_write_bytecode = True

spec = importlib.util.spec_from_file_location("check_apple_mobile_app", ROOT / "scripts/release/check-apple-mobile-app.py")
check = importlib.util.module_from_spec(spec)
sys.modules[spec.name] = check
spec.loader.exec_module(check)

LOCK = check.openssl_lock.read()
IOS, TVOS, MACOS, IOS_SIMULATOR, TVOS_SIMULATOR = 2, 3, 1, 7, 8
ARM64, X86_64 = 0x0100000C, 0x01000007
NAMES = {IOS: "iPhoneOS", TVOS: "AppleTVOS", IOS_SIMULATOR: "iPhoneSimulator", TVOS_SIMULATOR: "AppleTVSimulator"}
ENGINE = b"\0".join(check.ENGINE.values()) + b"\0"


def openssl(version: str, folder: str = "../source/", source: str = "crypto/evp/evp_enc.c") -> bytes:
    return f"\0OpenSSL {version} 1 Dec 2026\0{folder}{source}\0".encode()


def build_version(platform: int, lowest=(17, 0, 0), size: int = 24) -> bytes:
    first, second, third = (*lowest, 0)[:3]
    return struct.pack("<6I", 0x32, size, platform, first << 16 | second << 8 | third, 27 << 16, 0)


def macho(text: bytes, platform: int | None = IOS, lowest=(17, 0, 0), processor: int = ARM64, more: tuple = ()) -> bytes:
    commands = [struct.pack("<IIQQ", 0x1B, 24, 0, 0)]  # a UUID: a command that the check passes over
    if platform is not None:
        commands.append(build_version(platform, lowest))
    commands += more
    body = b"".join(commands)
    return struct.pack("<8I", 0xFEEDFACF, processor, 0, 2, len(commands), len(body), 0, 0) + body + b"\0" + text


def universal(*parts: tuple[int, bytes], long: bool = False, size: int | None = None) -> bytes:
    magic, layout = (0xCAFEBABF, ">IIQQII") if long else (0xCAFEBABE, ">5I")
    header, body, at = struct.pack(">II", magic, len(parts)), b"", 8 + struct.calcsize(layout) * len(parts)
    for processor, data in parts:
        entry = (processor, 0, at + len(body), len(data) if size is None else size, 0)
        header += struct.pack(layout, *entry, *((0,) if long else ()))
        body += data
    return header + body


class Case(unittest.TestCase):
    def setUp(self) -> None:
        self.folder = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.folder)
        self.lock = dict(LOCK)
        self.platform = IOS
        self.info: dict = {}
        self.text = ENGINE + openssl(LOCK["version"])
        self.files: dict[str, bytes | None] = {}

    def contents(self) -> dict[str, bytes]:
        info = {
            "CFBundleExecutable": "Photon",
            "CFBundleSupportedPlatforms": [NAMES[self.platform]],
            "MinimumOSVersion": "17.0",
        } | self.info
        files = {
            "Info.plist": plistlib.dumps(info, fmt=plistlib.FMT_BINARY),
            "Photon": macho(self.text, self.platform),
            "Assets.car": b"BOMStore",
        } | self.files
        return {name: data for name, data in files.items() if data is not None}

    def app(self) -> Path:
        app = self.folder / "Photon.app"
        for name, data in self.contents().items():
            (app / name).parent.mkdir(parents=True, exist_ok=True)
            (app / name).write_bytes(data)
        return app

    def package(self, prefix: str = "Payload/Photon.app/", more: dict[str, bytes] | None = None) -> Path:
        return self.zipped([(prefix + name, data) for name, data in self.contents().items()] + list((more or {}).items()))

    def zipped(self, entries: list[tuple[str, bytes]]) -> Path:
        package = self.folder / "Photon.ipa"
        with warnings.catch_warnings(), zipfile.ZipFile(package, "w") as archive:
            warnings.simplefilter("ignore")  # of a name that is there twice
            for name, data in entries:
                archive.writestr(name, data)
        return package

    def assertOnly(self, *parts: str, path: Path | None = None) -> None:
        """Exactly these problems, in any order: a case that trips another check too is not a good case."""
        problems = check.check(path or self.app(), self.lock)
        self.assertEqual(len(problems), len(parts), problems)
        for part in parts:
            self.assertTrue(any(part in problem for problem in problems), f"{part!r} not in {problems}")


class Good(Case):
    def test_each_platform(self) -> None:
        for self.platform in NAMES:
            with self.subTest(NAMES[self.platform]):
                self.assertOnly()

    def test_package(self) -> None:
        self.assertOnly(path=self.package())

    def test_package_with_folders_and_a_file_beside_the_app(self) -> None:
        more = {"Payload/": b"", "Payload/Photon.app/": b"", "iTunesMetadata.plist": b"x", "SwiftSupport/x": macho(b"")}
        self.assertOnly(path=self.package(more=more))

    def test_ring_and_libsrtp_have_a_crypto_folder_too(self) -> None:
        self.text += b"\0crypto/fipsmodule/ec/p256.c\0crypto/curve25519/curve25519.c\0crypto/limbs/limbs.c\0"
        for folder in ("chacha", "cipher", "hash", "kernel", "math", "poly1305", "replay"):
            self.text += f"\0../crypto/{folder}/x.c\0".encode()
        self.assertOnly()

    def test_text_that_only_speaks_of_openssl(self) -> None:
        for text in (
            "needs OpenSSL 1.1.1 or newer",
            "OpenSSL 1.1.1 is of 11 Sep 2018",
            "LibreSSL 4.0.0 or newer",
            "works with LibreSSL 4.0.0",
            "/build/chore-openssl-3.5.11/shells/photon/src/lib.rs",
            f"OpenSSL {LOCK['version']}.",
            "../tls/openssl/gtlsbio.c",
            "see crypto/evp/evp_enc.c",
        ):
            with self.subTest(text):
                self.text = ENGINE + openssl(LOCK["version"]) + f"\0{text}\0".encode()
                self.files["Frameworks/Other.framework/Other"] = macho(f"\0{text}\0".encode())
                self.assertOnly()

    def test_source_file_that_is_no_c_file(self) -> None:
        self.text += b"\0crypto/evp/evp_enc.cc\0crypto/evp/evp_enc.c:12\0"
        self.assertOnly()

    def test_a_text_file_may_name_any_version(self) -> None:
        self.files["licences/openssl.txt"] = openssl("1.1.1w")
        self.assertOnly()

    def test_a_framework_without_openssl(self) -> None:
        self.files["Frameworks/Other.framework/Other"] = macho(b"other")
        self.files["Frameworks/Other.framework/Info.plist"] = plistlib.dumps({"CFBundleSupportedPlatforms": ["MacOSX"]})
        self.assertOnly()

    def test_a_framework_for_an_older_system(self) -> None:
        for lowest in ((16, 0, 0), (9, 3, 5)):
            with self.subTest(lowest):
                self.files["Frameworks/Other.framework/Other"] = macho(b"", lowest=lowest)
                self.assertOnly()

    def test_17_is_17_0(self) -> None:
        for self.info["MinimumOSVersion"] in ("17", "17.0", "17.0.0"):
            with self.subTest(self.info["MinimumOSVersion"]):
                self.assertOnly()

    def test_a_link_to_nothing(self) -> None:
        app = self.app()
        os.symlink("nowhere", app / "gone")
        self.assertOnly(path=app)


class OpenSsl(Case):
    def test_another_version(self) -> None:
        for version in ("3.0.0", "3.6.0", "4.0.1", "3.5.10-dev", "3.5.10a"):
            with self.subTest(version):
                self.text = ENGINE + openssl(version, folder="")
                self.assertOnly(f"OpenSSL in the app's program is {version}, the lock has {LOCK['version']}")

    def test_two_versions_in_the_program(self) -> None:
        self.text += openssl("3.6.0")
        self.assertOnly(f"OpenSSL in the app's program is {LOCK['version']}, 3.6.0, the lock has")

    def test_the_own_text_in_its_other_forms(self) -> None:
        for text, version in (
            ("OpenSSL 1.1.1w  11 Sep 2023", "1.1.1w"),
            ("OpenSSL 4.0.0-beta1 9 Mar 2027", "4.0.0-beta1"),
            ("LibreSSL 4.0.0", "LibreSSL 4.0.0"),
        ):
            with self.subTest(text):
                self.text = ENGINE + openssl(LOCK["version"]) + f"\0{text}\0".encode()
                first, second = sorted((LOCK["version"], version))
                self.assertOnly(f"OpenSSL in the app's program is {first}, {second}, the lock has")

    def test_a_notice_does_not_count_as_the_version(self) -> None:
        for text in ("This app has OpenSSL {} under the Apache licence", "OpenSSL {} 1 Dec 2026 and more", "OpenSSL {}"):
            with self.subTest(text):
                self.text = ENGINE + f"\0{text.format(LOCK['version'])}\0".encode()
                self.assertOnly("OpenSSL in the app's program is no version")

    def test_another_version_in_another_file(self) -> None:
        for name in ("Frameworks/Other.framework/Other", "PlugIns/Share.appex/Share", "Z"):
            with self.subTest(name):
                self.files = {name: macho(openssl("3.6.0"))}
                shutil.rmtree(self.folder / "Photon.app", ignore_errors=True)
                self.assertOnly(f"OpenSSL in {name} is 3.6.0, the lock has {LOCK['version']}")

    def test_a_part_of_another_build_without_its_version(self) -> None:
        names = "crypto/cms/cms_lib.c crypto/evp/e_aes.c ssl/ssl_lib.c ssl/d1_lib.c ssl/s3_lib.c ssl/t1_lib.c ssl/statem/statem.c"
        names += " ssl/record/methods/tls1_meth.c providers/common/securitycheck.c providers/implementations/rands/drbg.c"
        names += " crypto/mem.c ssl/quic/quic_impl.c ssl/tls_srp.c providers/legacyprov.c engines/e_capi.c"
        for source in names.split():
            for folder in ("", "/a/folder/with+a-longer.name/", "../", "../openssl/", "libressl/"):
                with self.subTest(folder + source):
                    self.text = ENGINE + openssl(LOCK["version"]) + f"\0{folder}{source}\0".encode()
                    first, second = sorted((folder, "../source/"))
                    self.assertOnly(f"code of more than one build of OpenSSL, from the folders {first!r}, {second!r}")

    def test_a_part_of_another_build_in_another_file(self) -> None:
        for name in ("Frameworks/Other.framework/Other", "Z"):  # before the program and after it
            with self.subTest(name):
                shutil.rmtree(self.folder / "Photon.app", ignore_errors=True)
                self.files = {name: macho(b"\0crypto/cms/cms_lib.c\0")}
                self.assertOnly("code of more than one build of OpenSSL")

    def test_below_the_lock(self) -> None:
        self.text = ENGINE + openssl("3.5.9")
        self.assertOnly(f"OpenSSL in the app's program is 3.5.9, the lock has {LOCK['version']}")

    def test_the_lock_below_its_lowest(self) -> None:
        for version, lowest in (("3.5.10", "3.5.11"), ("3.5.9", "3.5.10"), ("3.5.10", "3.10.0"), ("3.5.10", "4.0.0")):
            with self.subTest(version):
                self.lock["version"], self.lock["lowest"] = version, lowest
                self.text = ENGINE + openssl(version)
                self.assertOnly(f"the lock's OpenSSL {version} is below its lowest, {lowest}")

    def test_no_version(self) -> None:
        self.text = ENGINE
        self.assertOnly("OpenSSL in the app's program is no version")

    def test_the_version_in_another_file_does_not_count(self) -> None:
        self.text = ENGINE
        self.files["Frameworks/Other.framework/Other"] = macho(openssl(LOCK["version"]))
        self.assertOnly("OpenSSL in the app's program is no version")


class Texts(unittest.TestCase):
    """What a file names, apart from an app."""

    def test_the_rule_that_the_android_check_shares(self) -> None:
        for text, found in ((b"OpenSSL 3.6.0 1 Dec 2026", {"3.6.0"}), (b"OpenSSL 3.6.0\0", set()), (b"OpenSSL 3.6 ", set())):
            with self.subTest(text):
                self.assertEqual(check.openssl_lock.versions(text), found)

    def test_bytes_of_code_in_front_of_a_name(self) -> None:
        for code in (b"\0\x14", b"\0K", b"\0ab", b"\xc0\x03\x5f\xd6"):
            with self.subTest(code):
                self.assertEqual(check.openssl_lock.folders(code + b"../source/crypto/evp/evp_lib.c\0"), set())

    def test_no_text_before_the_name(self) -> None:
        self.assertEqual(check.openssl_lock.folders(b"../source/crypto/evp/evp_lib.c\0"), {"../source/"})

    def test_a_path_that_is_too_long(self) -> None:
        name = b"crypto/evp/evp_lib.c\0"
        self.assertEqual(check.openssl_lock.folders(b"\0" + b"a/" * 100 + name), {"a/" * 100})
        self.assertEqual(check.openssl_lock.folders(b"\0" + b"a/" * 1000 + name), set())

    def test_the_locked_libraries(self) -> None:
        """Runs where scripts/build/build-apple-media.sh has made them. That script makes the same comparison itself."""
        made = sorted((ROOT / "build/tvos-deps/media").glob("*/lib[sc][sr]*.a"))
        if not made:
            self.skipTest("no OpenSSL in build/tvos-deps/media")
        for library in made:
            with self.subTest(library.parent.name + "/" + library.name):
                self.assertEqual(len(check.openssl_lock.folders(library.read_bytes())), 1)


class Engine(Case):
    def test_none(self) -> None:
        self.text = b"Photon"
        self.assertOnly("text of gstwebrtc", "text of gstdtls", "text of nice", "OpenSSL in the app's program is no version")

    def test_openssl_alone_is_no_engine(self) -> None:
        self.text = openssl(LOCK["version"])
        self.assertOnly("text of gstwebrtc", "text of gstdtls", "text of nice")

    def test_a_part_is_missing(self) -> None:
        for part, mark in check.ENGINE.items():
            with self.subTest(part):
                self.text = ENGINE.replace(mark, b"") + openssl(LOCK["version"])
                self.assertOnly(f"no media engine: the app's program does not have the text of {part}")

    def test_in_another_file_it_does_not_count(self) -> None:
        self.text = openssl(LOCK["version"])
        self.files |= {"Frameworks/Other.framework/Other": macho(ENGINE), "notes.txt": ENGINE}
        self.assertOnly("text of gstwebrtc", "text of gstdtls", "text of nice")


class Images(Case):
    def test_another_platform(self) -> None:
        for platform, name in ((IOS_SIMULATOR, "iOS simulator"), (TVOS, "tvOS"), (MACOS, "macOS"), (99, "platform 99")):
            with self.subTest(name):
                self.files["Photon"] = macho(self.text, platform)
                self.assertOnly(f"Photon is for arm64, {name} 17.0; the app is for arm64, iOS 17.0")

    def test_the_other_simulator(self) -> None:
        self.platform = IOS_SIMULATOR
        self.files["Photon"] = macho(self.text, TVOS_SIMULATOR)
        self.assertOnly("Photon is for arm64, tvOS simulator 17.0; the app is for arm64, iOS simulator 17.0")

    def test_a_framework_for_a_newer_system(self) -> None:
        for lowest, name in (((18, 0, 0), "18.0"), ((17, 2, 0), "17.2"), ((17, 0, 1), "17.0.1")):
            with self.subTest(name):
                self.files["Frameworks/Other.framework/Other"] = macho(b"", lowest=lowest)
                self.assertOnly(f"Other is for arm64, iOS {name}; the app is for arm64, iOS 17.0")

    def test_no_platform(self) -> None:
        self.files["Photon"] = macho(self.text, None)
        self.assertOnly("Photon is for arm64, no platform")

    def test_only_the_old_command_for_the_lowest_system(self) -> None:
        self.files["Photon"] = macho(self.text, None, more=(struct.pack("<4I", 0x25, 16, 17 << 16, 17 << 16),))
        self.assertOnly("Photon is for arm64, no platform")

    def test_two_platforms(self) -> None:
        old = [struct.pack("<4I", command, 16, 14 << 16, 14 << 16) for command in (0x24, 0x25, 0x2F, 0x30)]
        for more in (build_version(MACOS), build_version(IOS), *old):
            with self.subTest(more[:12]):
                self.files["Photon"] = macho(self.text, more=(more,))
                self.assertOnly("Photon: more than one load command that names a platform")

    def test_encrypted(self) -> None:
        for command in (0x21, 0x2C):
            with self.subTest(command):
                self.files["Photon"] = macho(self.text, more=(struct.pack("<6I", command, 24, 0x4000, 0x4000, 1, 0),))
                self.assertOnly("Photon is encrypted")

    def test_the_second_part_is_encrypted(self) -> None:
        encrypted = macho(self.text, more=(struct.pack("<6I", 0x2C, 24, 0x4000, 0x4000, 1, 0),))
        self.files["Photon"] = universal((ARM64, macho(self.text)), (ARM64, encrypted))
        self.assertOnly("Photon is encrypted")

    def test_ready_to_be_encrypted(self) -> None:
        self.files["Photon"] = macho(self.text, more=(struct.pack("<6I", 0x2C, 24, 0x4000, 0x4000, 0, 0),))
        self.assertOnly()

    def test_two_processors(self) -> None:
        parts = (ARM64, macho(self.text)), (X86_64, macho(self.text, processor=X86_64))
        for long in (False, True):
            with self.subTest(long):
                self.files["Photon"] = universal(*parts, long=long)
                self.assertOnly("Photon is for x86_64, iOS 17.0")

    def test_one_processor_in_a_universal_file(self) -> None:
        for long in (False, True):
            with self.subTest(long):
                self.files["Photon"] = universal((ARM64, macho(self.text)), long=long)
                self.assertOnly()

    def test_a_universal_file_whose_part_is_cut_off(self) -> None:
        self.files["Photon"] = universal((ARM64, macho(self.text)), size=40)
        self.assertOnly("Photon: cut off")

    def test_a_universal_file_with_nothing_in_it(self) -> None:
        self.files["Other"] = universal()
        self.assertOnly("Other: a universal file with nothing in it")

    def test_a_load_command_without_a_size(self) -> None:
        self.files["Other"] = macho(b"", None, more=(build_version(IOS, size=0),))
        self.assertOnly("Other: a load command without a size")

    def test_cut_off(self) -> None:
        self.files["Frameworks/Other.framework/Other"] = macho(b"")[:40]
        self.assertOnly("Other: cut off")

    def test_32_bits_and_the_other_byte_order(self) -> None:
        for magic in (b"\xce\xfa\xed\xfe", b"\xfe\xed\xfa\xce", b"\xfe\xed\xfa\xcf"):
            with self.subTest(magic):
                self.files["Old"] = magic + bytes(64)
                self.assertOnly("Old: not a 64-bit Mach-O file")


class App(Case):
    def test_a_static_library(self) -> None:
        for kind in (b"!<arch>\n", b"!<thin>\n", b"BC\xc0\xde", b"\xde\xc0\x17\x0b"):
            with self.subTest(kind):
                self.files["libother.a"] = kind + openssl(LOCK["version"])
                self.assertOnly("libother.a: a static library or bitcode")

    def test_no_program(self) -> None:
        self.files = {"Photon": None, "Other": macho(self.text)}
        self.assertOnly("the app's program, Photon, is missing")

    def test_no_program_named(self) -> None:
        self.files["None"] = macho(self.text)
        for self.info["CFBundleExecutable"] in ("", 1):
            with self.subTest(self.info["CFBundleExecutable"]):
                self.assertOnly("Info.plist names no program")
        info = plistlib.loads(self.contents()["Info.plist"])
        del info["CFBundleExecutable"]
        self.files["Info.plist"] = plistlib.dumps(info)
        self.assertOnly("Info.plist names no program")

    def test_no_info(self) -> None:
        self.files["Info.plist"] = None
        self.assertOnly("Info.plist is missing")

    def test_no_info_and_a_lock_below_its_lowest(self) -> None:
        self.files["Info.plist"] = None
        self.lock["version"], self.lock["lowest"] = "3.5.10", "3.5.11"
        self.assertOnly("Info.plist is missing", "is below its lowest")

    def test_info_of_something_else(self) -> None:
        for key, value in (
            ("CFBundleSupportedPlatforms", ["MacOSX"]),
            ("CFBundleSupportedPlatforms", ["iPhoneOS", "AppleTVOS"]),
            ("CFBundleSupportedPlatforms", "iPhoneOS"),
            ("CFBundleSupportedPlatforms", [1, 2]),
            ("CFBundleSupportedPlatforms", []),
            ("MinimumOSVersion", ""),
            ("MinimumOSVersion", "new"),
            ("MinimumOSVersion", "17.0.0.1"),
        ):
            with self.subTest(f"{key} {value}"):
                self.info = {key: value}
                self.assertOnly("Info.plist does not say that this is an iOS or tvOS app")

    def test_info_that_cannot_be_read(self) -> None:
        for data in (b"<?xml version='1.0'?><plist><dict><key>CFBundleExecutable</key>", b"bplist00", b"", b"text"):
            with self.subTest(data):
                self.files["Info.plist"] = data
                self.assertOnly("Info.plist cannot be read")

    def test_info_that_is_a_list(self) -> None:
        self.files["Info.plist"] = plistlib.dumps(["iPhoneOS"])
        self.assertOnly("Info.plist is no list of names and values")

    def test_a_link_to_a_folder(self) -> None:
        app = self.app()
        (self.folder / "Other.framework").mkdir()
        (app / "Frameworks").mkdir()
        os.symlink(self.folder / "Other.framework", app / "Frameworks/Other.framework")
        self.assertOnly("Frameworks/Other.framework is a symbolic link to a folder", path=app)

    def test_a_link_to_a_file(self) -> None:
        app = self.app()
        (self.folder / "other").write_bytes(macho(openssl("3.6.0")))
        os.symlink(self.folder / "other", app / "other")
        self.assertOnly("OpenSSL in other is 3.6.0", path=app)

    def test_package_with_another_version_beside_the_app(self) -> None:
        path = self.package(more={"SwiftSupport/other": macho(openssl("3.6.0"))})
        self.assertOnly("OpenSSL in SwiftSupport/other is 3.6.0", path=path)

    def test_package_with_a_wrong_file_beside_the_app(self) -> None:
        for data, problem in (
            (macho(b"", MACOS), "SwiftSupport/x is for arm64, macOS 17.0"),
            (b"!<arch>\n", "SwiftSupport/x: a static library or bitcode"),
            (macho(b"")[:40], "SwiftSupport/x: cut off"),
        ):
            with self.subTest(problem):
                self.assertOnly(problem, path=self.package(more={"SwiftSupport/x": data}))

    def test_package_with_the_program_beside_the_app(self) -> None:
        self.files = {"Photon": None}
        self.assertOnly("the app's program, Photon, is missing", path=self.package(more={"Photon": macho(self.text)}))

    def test_package_with_another_info(self) -> None:
        good = self.contents()["Info.plist"]
        self.info["CFBundleSupportedPlatforms"] = ["MacOSX"]
        app = [("Payload/Photon.app/" + name, data) for name, data in self.contents().items()]
        for name in ("Info.plist", "Payload/Photon.app/Frameworks/Other.framework/Info.plist"):
            for entries in ([(name, good), *app], [*app, (name, good)]):
                with self.subTest(entries[0][0] + " first"):
                    self.assertOnly("Info.plist does not say", path=self.zipped(entries))

    def test_package_with_a_name_twice(self) -> None:
        entries = [("Payload/Photon.app/" + name, data) for name, data in self.contents().items()]
        other = ("Payload/Photon.app/Photon", macho(openssl("3.6.0")))
        for path in (lambda: self.zipped([other, *entries]), lambda: self.zipped([*entries, other])):
            self.assertOnly("the package has two files with the name 'Payload/Photon.app/Photon'", path=path())

    def test_package_with_a_name_that_leads_elsewhere(self) -> None:
        for name in ("Payload/Photon.app/x/../Photon", "Payload/Photon.app//Photon", "/Photon", "../Photon", "./x", "x/"):
            with self.subTest(name):
                self.assertOnly(f"the package has a file with the name {name!r}", path=self.package(more={name: b"x"}))

    def test_package_without_an_app(self) -> None:
        self.assertOnly("0 apps in the package", path=self.package("Photon.app/"))

    def test_package_with_two_apps(self) -> None:
        self.assertOnly("2 apps in the package", path=self.package(more={"Payload/Other.app/Other": b""}))


class Main(Case):
    def run_main(self, *arguments: str) -> tuple[int, str, str]:
        out, err = io.StringIO(), io.StringIO()
        with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
            status = check.main(list(arguments))
        return status, out.getvalue(), err.getvalue()

    def test_good(self) -> None:
        status, out, _ = self.run_main(str(self.app()))
        self.assertEqual((status, f"the text of one OpenSSL, {LOCK['version']}" in out), (0, True))

    def test_wrong(self) -> None:
        self.text = b""
        status, _, err = self.run_main(str(self.app()))
        self.assertEqual((status, "must not be given out" in err), (1, True))

    def assertRefused(self, path: Path, part: str) -> None:
        status, out, err = self.run_main(str(path))
        self.assertEqual((status, out, len(err.splitlines())), (1, "", 2), err)
        self.assertIn(part, err)

    def test_no_app(self) -> None:
        (self.folder / "Photon.ipa").write_bytes(b"no package")
        self.assertRefused(self.folder / "Photon.ipa", "cannot be checked: File is not a zip file")
        self.assertRefused(self.folder / "absent.app", "cannot be checked: [Errno 2]")
        self.assertRefused(self.folder, "Info.plist is missing")

    @unittest.skipIf(os.geteuid() == 0, "root reads everything")
    def test_what_may_not_be_read(self) -> None:
        self.files["Frameworks/Other.framework/Other"] = macho(openssl("3.6.0"))
        app = self.app()
        for name in ("Frameworks/Other.framework/Other", "Frameworks/Other.framework"):
            with self.subTest(name):
                mode = (app / name).stat().st_mode
                (app / name).chmod(0)
                self.addCleanup((app / name).chmod, mode)
                self.assertRefused(app, "Permission denied")
                (app / name).chmod(mode)

    def test_an_encrypted_package(self) -> None:
        path = self.package()
        data = bytearray(path.read_bytes())
        for start, flags in ((b"PK\3\4", 6), (b"PK\1\2", 8)):
            at = -1
            while (at := data.find(start, at + 1)) >= 0:
                data[at + flags] |= 1
        path.write_bytes(data)
        self.assertRefused(path, "is encrypted, password required")

    def test_a_damaged_package(self) -> None:
        path = self.package()
        path.write_bytes(path.read_bytes().replace(ENGINE[:20], b"x" * 20))
        self.assertRefused(path, "Bad CRC-32")

    def test_a_damaged_package_with_packed_files(self) -> None:
        path = self.folder / "Photon.ipa"
        with zipfile.ZipFile(path, "w", zipfile.ZIP_DEFLATED) as archive:
            for name, data in self.contents().items():
                archive.writestr("Payload/Photon.app/" + name, data)
            start = archive.getinfo("Payload/Photon.app/Photon").header_offset + 30 + len("Payload/Photon.app/Photon")
        data = bytearray(path.read_bytes())
        data[start : start + 40] = b"\xff" * 40
        path.write_bytes(data)
        self.assertRefused(path, "cannot be checked: Error -3")

    def test_a_package_with_a_file_that_goes_on_after_its_end(self) -> None:
        path = self.package()
        data = bytearray(path.read_bytes())
        last = data.rfind(b"PK\1\2")
        struct.pack_into("<II", data, last + 20, 1 << 20, 1 << 20)
        path.write_bytes(data)
        self.assertRefused(path, "cannot be checked: ")

    def test_a_lock_that_cannot_be_compared(self) -> None:
        app, lock = self.app(), self.folder / "openssl-lock.json"
        for text, part in (
            ('{"version": "3.5.10"}', "the OpenSSL lock has no 'lowest'"),
            ('{"lowest": "3.5.10"}', "the OpenSSL lock has no 'version'"),
            ('{"version": "3.5.10-dev", "lowest": "3.5.10"}', "'3.5.10-dev' is no plain version number"),
            ('{"version": "3.5.10", "lowest": 3}', "3 is no plain version number"),
            ('{"version": "3.5.\uff11\uff10", "lowest": "3.5.10"}', "is no plain version number"),
            ('["3.5.10"]', "openssl-lock.json is no list of names and values"),
            ("{", "cannot be checked: Expecting"),
        ):
            with self.subTest(text):
                lock.write_text(text)
                read = check.openssl_lock.read
                with unittest.mock.patch.object(check.openssl_lock, "read", lambda: read(lock)):
                    self.assertRefused(app, part)

    def test_usage(self) -> None:
        self.assertEqual(self.run_main()[0], 2)


if __name__ == "__main__":
    unittest.main()
