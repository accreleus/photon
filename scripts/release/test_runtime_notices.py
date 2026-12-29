#!/usr/bin/env python3
"""Tests for scripts/release/runtime_notices.py and its two callers, without a build.

The generator and the bundle check run for real, against a made-up Homebrew: a `brew` on PATH that
answers `--prefix` and `list --versions` from a temporary directory.
"""
from __future__ import annotations

import csv
import hashlib
import json
import os
import re
import shutil
import struct
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(REPO_ROOT / "scripts" / "release"))

import embedded_notices  # noqa: E402
import runtime_notices as mod  # noqa: E402
import rust_std  # noqa: E402

TABLE = REPO_ROOT / "docs" / "licenses" / "gstreamer-macos-runtime.tsv"
COPIED = (
    "scripts/release/generate-gstreamer-sbom.sh",
    "scripts/release/check-macos-bundle-licences.sh",
    "scripts/release/mach_o_same_code.py",
    "scripts/release/runtime_notices.py",
    "scripts/release/embedded_notices.py",
    "scripts/release/gstreamer_linux_notices.py",
    "scripts/release/rust_std.py",
    "packaging/licenses/embedded-notices.tsv",
    "scripts/build/stage-gstreamer-macos.sh",
    "docs/licenses/gstreamer-macos-runtime.tsv",
    "docs/licenses/gstreamer-macos-release-lock.json",
)
ROWS = embedded_notices.load_rows(rust_std.TABLE)
VERSIONS = sorted({r.version for r in ROWS if r.crate == "rust-std"})
# The Rust that the committed runtime's plugin is built with, and one that the record also has.
RUST, OTHER_RUST = VERSIONS[-1], VERSIONS[0]
STD = "/cargo/deps/gimli-0.34.0/src/lib.rs"
BSD = "Copyright (c) 2001 A Holder\n\nRedistribution and use in source and binary forms, with or without\nmodification, are permitted.\n"
LGPL = "                  GNU LESSER GENERAL PUBLIC LICENSE\n                       Version 2.1, February 1999\n\n  TERMS AND CONDITIONS FOR COPYING, DISTRIBUTION AND MODIFICATION\n"
# PCRE2 10.47's COPYING, in full.
PCRE2_POINTER = "PCRE2 LICENCE\n\nPlease see the file LICENCE in the PCRE2 distribution for licensing details.\n\nEnd\n"
NICE_OPENSSL, NICE_GNUTLS = b"\0_HMAC_Init_ex\0_nice_agent_new\0", b"\0_gnutls_hmac_init\0_nice_agent_new\0"
BREW = """#!/bin/bash
case "$1" in
    --prefix) echo "$FAKE_BREW/$2" ;;
    list) if [[ $# -eq 3 ]]; then echo "$3 $(cat "$FAKE_BREW/$3/.version")"; fi ;;
esac
"""


def mach_o(code: bytes, dependency: bytes = b"/opt/homebrew/libx.dylib", signature: bytes = b"") -> bytes:
    """A 64-bit library with one section, one load command that staging rewrites, and a signature."""
    load = dependency.ljust(64, b"\0")
    at = 32 + 152 + 8 + len(load)
    segment = struct.pack("<II16sQQQQIIII", 0x19, 152, b"__TEXT", 0, 4096, 0, 4096, 5, 5, 1, 0)
    section = struct.pack("<16s16sQQIIIIIIII", b"__text", b"__TEXT", 0, len(code), at, 0, 0, 0, 0, 0, 0, 0)
    header = struct.pack("<IIIIIIII", 0xFEEDFACF, 0x0100000C, 0, 6, 2, 152 + 8 + len(load), 0, 0)
    return header + segment + section + struct.pack("<II", 0x0C, 8 + len(load)) + load + code + signature


def table() -> list[list[str]]:
    with TABLE.open(encoding="utf-8", newline="") as fh:
        return [r for r in csv.reader(fh, delimiter="\t") if r and not r[0].startswith("#")]


class Case(unittest.TestCase):
    def setUp(self) -> None:
        self.tmp = Path(tempfile.mkdtemp(prefix="photon-runtime-notices."))
        self.addCleanup(shutil.rmtree, self.tmp)
        self.locate()
        self.fill()

    def locate(self) -> None:
        self.repo = self.tmp / "repo"
        self.texts = self.repo / "packaging" / "licenses" / "gstreamer-macos"
        self.tsv = self.texts / "texts.tsv"
        self.brew = self.tmp / "brew"
        self.app = self.tmp / "Photon.app"
        self.plugin = self.app / "Contents/PlugIns/gstreamer" / mod.PLUGIN_LIBRARY
        self.runtime = self.app / "Contents/Resources/ThirdPartyLicenses/runtime"
        self.bin = self.tmp / "bin"
        self.crates = [("tokio", "1.54.1"), ("rtp-types", "0.2.0")]

    def fill(self) -> None:
        for name in COPIED:
            (self.repo / name).parent.mkdir(parents=True, exist_ok=True)
            shutil.copy2(REPO_ROOT / name, self.repo / name)
        shutil.copytree(mod.TEXTS_DIR, self.texts)
        shutil.copytree(REPO_ROOT / "packaging/licenses/vendor", self.repo / "packaging/licenses/vendor")
        licences = {}
        for package, version, licence, *_ in table():
            (self.brew / package).mkdir(parents=True)
            (self.brew / package / ".version").write_text(version)
            licences[package] = licence
        # The files the packages install, made up, and texts.tsv with their hashes.
        lines = []
        for line in self.tsv.read_text(encoding="utf-8").splitlines():
            row = line.split("\t")
            if not line.startswith("#") and row[3] == "-":
                package, name = row[0], row[2][len(row[0]) + 1 :]
                if name.startswith("AUTHORS"):
                    text = f"The authors of {package}\n"
                else:
                    text = LGPL if "LGPL" in licences[package] else BSD
                text += f"({package} {name})\n"
                (self.brew / package / name).write_text(text)
                row[4] = hashlib.sha256(text.encode()).hexdigest()
                line = "\t".join(row)
            lines.append(line)
        self.tsv.write_text("\n".join(lines) + "\n", encoding="utf-8")
        contents = self.app / "Contents"
        for folder in ("Frameworks", "PlugIns/gstreamer", "Helpers", "Resources/ThirdPartyLicenses"):
            (contents / folder).mkdir(parents=True)
        for name in ("libpcre2-8.0.dylib", "libintl.8.dylib", "libusrsctp.2.dylib", "libX11.6.dylib", "libxcb.1.dylib"):
            (contents / "Frameworks" / name).write_bytes(b"native")
        for i in range(40):
            (contents / f"Frameworks/libgst{i}-1.0.0.dylib").write_bytes(b"native")
        plugins = self.brew / "gstreamer/lib/gstreamer-1.0"
        plugins.mkdir(parents=True)
        self.write_plugin(self.crates)
        # Staging rewrites the load commands of every plugin and signs it, also of the patched one.
        self.install_and_stage("libgstdtls.dylib", b"dtls code")
        self.install_and_stage(mod.PATCHED_LIBRARY, b"stock code", b"code [photon-patched: av1C synthesis]")
        self.install_own("libnice", "libnice", mod.LIBNICE, NICE_OPENSSL, NICE_GNUTLS)
        self.install_own("libintl", "gettext", "libintl.8.dylib", b"photon's libintl", b"homebrew's libintl")
        # What gettext installs is for its programs.
        (self.brew / "gettext/COPYING").write_text("GNU GENERAL PUBLIC LICENSE\nTERMS AND CONDITIONS FOR COPYING\n")
        # The plugins here are made up, and test_plugin_licences.py tries the real script with real ones.
        (self.repo / "scripts/release/plugin_licences.py").write_text('import sys; print("asked", sys.argv[1])\n')
        # The app's own program and its notices are test_rust_std.py's to test; here they pass.
        (contents / "MacOS").mkdir()
        commit = rust_std.commit_of(RUST, ROWS)
        (contents / "MacOS/Photon").write_bytes(f"/rustc/{commit}/library/std/src/io.rs\0{STD}\0".encode())
        listed = f"{rust_std.named(RUST, commit)}\n\n{'=' * 80}\nPhoton (MIT)\n"
        listed = embedded_notices.apply_rows(listed, ROWS, frozenset({("rust-std", RUST)}))
        (contents / "Resources/ThirdPartyLicenses/THIRD-PARTY-NOTICES.txt").write_text(listed, encoding="utf-8")
        (contents / "Resources/ThirdPartyLicenses/GStreamer-macOS.md").write_text("text\n")
        self.bin.mkdir()
        (self.bin / "brew").write_text(BREW)
        (self.bin / "brew").chmod(0o755)

    def write_plugin(self, crates: list[tuple[str, str]], rust: str = "", *more: str) -> None:
        """The plugin with the paths that panic messages keep, as staged and in the bottle."""
        rust = rust or rust_std.commit_of(RUST, ROWS)
        paths = [f"/rustc/{rust}/library/std/src/io.rs", STD, *more]
        paths += [f"/build/registry/src/index.crates.io-1949cf8c6b5b557f/{c}-{v}/src/lib.rs" for c, v in crates]
        paths.append("/build/git/checkouts/gstreamer-rs-66ec26b38a5f7ca5/725dd16/gstreamer-audio/src/caps.rs")
        data = mach_o(b"\0" + "\0".join(paths).encode() + b"\0\xff")
        self.plugin.write_bytes(data)
        (self.brew / "gstreamer/lib/gstreamer-1.0" / mod.PLUGIN_LIBRARY).write_bytes(data)

    def install_and_stage(self, name: str, code: bytes, staged_code: bytes | None = None) -> None:
        (self.brew / "gstreamer/lib/gstreamer-1.0" / name).write_bytes(mach_o(code))
        staged = mach_o(staged_code or code, b"@rpath/libx.dylib", b"signature")
        (self.app / "Contents/PlugIns/gstreamer" / name).write_bytes(staged)

    def install_own(self, name: str, package: str, library: str, own: bytes, homebrews: bytes, staged: bytes | None = None) -> None:
        """Homebrew's in Homebrew, Photon's where its script leaves it, and `staged` in the app (Photon's if not given)."""
        for path, code in (
            (self.brew / package / "lib" / library, homebrews),
            (self.repo / "third_party/build" / name / library, own),
            (self.app / "Contents/Frameworks" / library, own if staged is None else staged),
        ):
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(mach_o(code, signature=str(path).encode()))

    def sbom(self) -> dict:
        return json.loads((self.runtime.parent / "gstreamer-runtime.spdx.json").read_text())

    def origins(self) -> dict[str, str]:
        return {f["fileName"].rpartition("/")[2]: f["comment"] for f in self.sbom()["files"]}

    def edit_rows(self, edit) -> None:
        """Replace the rows of texts.tsv, in the copy of the repository, by `edit(rows)`."""
        lines = self.tsv.read_text(encoding="utf-8").splitlines()
        rows = edit([line.split("\t") for line in lines if not line.startswith("#")])
        self.tsv.write_text("".join("\t".join(row) + "\n" for row in rows), encoding="utf-8")

    def run_script(self, name: str, *, release: bool = True) -> tuple[int, str]:
        env = dict(os.environ, PATH=f"{self.bin}:{os.environ['PATH']}", FAKE_BREW=str(self.brew))
        env["PHOTON_RELEASE_STAGING"] = "1" if release else "0"
        result = subprocess.run(
            ["bash", str(self.repo / "scripts/release" / name), str(self.app)],
            env=env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, universal_newlines=True,
        )
        return result.returncode, result.stdout

    def generate(self, *, release: bool = True) -> tuple[int, str]:
        return self.run_script("generate-gstreamer-sbom.sh", release=release)

    def check(self) -> tuple[int, str]:
        return self.run_script("check-macos-bundle-licences.sh")

    def assert_fails(self, result: tuple[int, str], *needles: str) -> None:
        self.assertNotEqual(result[0], 0, result[1])
        for needle in needles:
            self.assertIn(needle, result[1])

    def assert_passes(self, result: tuple[int, str]) -> None:
        self.assertEqual(result[0], 0, result[1])


class GeneratorTest(Case):
    def test_complete_runtime_passes_generator_and_bundle_check(self) -> None:
        self.assert_passes(self.generate())
        result = self.check()
        self.assert_passes(result)
        # The sentence says what was compared: records and names.
        self.assertTrue(result[1].endswith(
            f"==> licence check passed: {len(self.sbom()['files'])} bundled native files, all recorded in the SBOM, "
            "each\n    under licences that the app may have\n"), result[1])
        names = {f.name for f in self.runtime.iterdir()}
        self.assertIn("pcre2-LICENCE.md", names)
        self.assertIn("libusrsctp-LICENSE.md", names)
        self.assertIn("libusrsctp-SOURCE-NOTICES.txt", names)
        self.assertIn("libnice-AUTHORS", names)
        self.assertIn(mod.PLUGIN_NOTICES, names)
        self.assertIn("GNU LESSER GENERAL PUBLIC LICENSE", (self.runtime / "gettext-COPYING.LIB").read_text())
        # Not the text that Homebrew's gettext installs, which is that of its programs.
        self.assertIn("The gettext-runtime package is partially under the LGPL", (self.runtime / "gettext-COPYING").read_text())
        self.assertIn("Mozilla Public License Version 2.0", (self.runtime / mod.PLUGIN_MPL).read_text())
        notices = (self.runtime / mod.PLUGIN_NOTICES).read_text(encoding="utf-8")
        self.assertIn(f"\n{rust_std.named(RUST, rust_std.commit_of(RUST, ROWS))}\n", notices)
        self.assertIn("the crate hashbrown 0.17.1, inside the Rust standard library", notices)

    def test_the_standard_library_is_that_of_the_compiler_in_the_plugin(self) -> None:
        self.write_plugin(self.crates, rust_std.commit_of(OTHER_RUST, ROWS))
        self.assert_passes(self.generate())
        self.assert_passes(self.check())
        notices = (self.runtime / mod.PLUGIN_NOTICES).read_text(encoding="utf-8")
        self.assertEqual(set(re.findall(r"^  \* rust-std ([^\s:]+)", notices, re.M)), {OTHER_RUST})

    def test_a_compiler_without_compared_texts_fails(self) -> None:
        self.write_plugin(self.crates, "0" * 40)
        self.assert_fails(self.generate(), f"no notices for the standard library of Rust commit {'0' * 40}")
        code, output = self.generate(release=False)
        self.assertEqual(code, 0, output)
        self.assertIn("WARNING: runtime licence texts: libgstrsrtp.dylib: there are no notices", output)

    def test_pointer_only_text_fails(self) -> None:
        (self.brew / "pcre2/LICENCE.md").unlink()
        (self.brew / "pcre2/COPYING").write_text(PCRE2_POINTER)
        self.assert_fails(self.generate(), "pcre2-COPYING only points to LICENCE, which is not there")

    def test_missing_licence_fails(self) -> None:
        (self.brew / "pcre2/LICENCE.md").unlink()
        self.assert_fails(self.generate(), "no licence text for pcre2", "pcre2-LICENCE.md is missing")

    def test_missing_authors_file_fails(self) -> None:
        (self.brew / "libnice/AUTHORS").unlink()
        self.assert_fails(self.generate(), "libnice-AUTHORS is missing")

    def test_new_or_changed_file_of_a_package_fails(self) -> None:
        (self.brew / "opus/NOTICE").write_text("new\n")
        self.assert_fails(self.generate(), "opus-NOTICE is not in texts.tsv")
        (self.brew / "opus/NOTICE").unlink()
        (self.brew / "opus/COPYING").write_text(BSD)
        self.assert_fails(self.generate(), "opus-COPYING is not the text that texts.tsv lists for opus")

    def test_dropped_row_fails(self) -> None:
        for name, library in (
            ("libusrsctp-SOURCE-NOTICES.txt", "libusrsctp.2.dylib"),
            ("gettext-COPYING.LIB", "libintl.8.dylib"),
            (mod.PLUGIN_NOTICES, mod.PLUGIN_LIBRARY),
        ):
            with self.subTest(name):
                before = self.tsv.read_text(encoding="utf-8")
                self.edit_rows(lambda rows: [row for row in rows if row[2] != name])
                self.assert_fails(self.generate(), f"{library} needs {name}, which is missing")
                self.tsv.write_text(before, encoding="utf-8")

    def test_swapped_rows_fail(self) -> None:
        def swap(a: str, b: str):
            def edit(rows: list[list[str]]) -> list[list[str]]:
                first, second = (next(r for r in rows if r[2] == name) for name in (a, b))
                first[3:5], second[3:5] = second[3:5], first[3:5]
                return rows

            return edit

        for a, b, error in (
            ("gstreamer-dtls-LICENSE.txt", "gstreamer-sctp-LICENSE.txt", "does not have 'Copyright (c) 2014, Ericsson AB.'"),
            ("glib-COPYING", "gettext-COPYING.LIB", "is not in glib-2.90.3/"),
        ):
            with self.subTest(a):
                before = self.tsv.read_text(encoding="utf-8")
                self.edit_rows(swap(a, b))
                self.assert_fails(self.generate(), error)
                self.tsv.write_text(before, encoding="utf-8")

    def test_two_different_files_of_one_name_fail(self) -> None:
        (self.brew / "pcre2/share/doc").mkdir(parents=True)
        (self.brew / "pcre2/share/doc/LICENCE.md").write_text("other\n")
        self.assert_fails(self.generate(), "installs two different files named LICENCE.md")

    def test_names_that_only_look_like_a_licence_are_not_copied(self) -> None:
        man = self.brew / "openssl@4/share/man/man3"
        man.mkdir(parents=True)
        (man / "NOTICEREF_new.3ssl.gz").write_bytes(b"x")
        (self.brew / "gstreamer/license-translations.dict").write_text("x")
        self.assert_passes(self.generate())
        self.assertFalse([f.name for f in self.runtime.iterdir() if f.suffix in (".gz", ".dict")])

    def test_missing_plugin_notices_fail(self) -> None:
        (self.texts / mod.PLUGIN_NOTICES).unlink()
        self.assert_fails(self.generate(), f"{mod.PLUGIN_NOTICES} is missing")

    def test_plugin_notices_for_another_version_fail(self) -> None:
        path = self.texts / mod.PLUGIN_NOTICES
        text = path.read_text(encoding="utf-8")
        path.write_text(re.sub(r"(?m)^GStreamer version: .*$", "GStreamer version: 1.28.6", text), encoding="utf-8")
        self.assert_fails(self.generate(), "was made for GStreamer 1.28.6, not 1.28.10")

    def test_plugin_notices_without_a_text_fail(self) -> None:
        path = self.texts / mod.PLUGIN_NOTICES
        text = path.read_text(encoding="utf-8")
        start = text.index("Permission is hereby granted")
        path.write_text(text[:start] + text[text.index("\n=====", start) :], encoding="utf-8")
        self.assert_fails(self.generate(), f"SHA-256 of {mod.PLUGIN_NOTICES}")

    def test_text_for_another_version_fails(self) -> None:
        text = self.tsv.read_text(encoding="utf-8").replace("glib\t2.90.3\t", "glib\t2.88.3\t")
        self.tsv.write_text(text, encoding="utf-8")
        self.assert_fails(self.generate(), "glib-COPYING was taken from glib 2.88.3")

    def test_changed_text_fails(self) -> None:
        with (self.texts / "glib-2.90.3/COPYING").open("a") as fh:
            fh.write("x")
        self.assert_fails(self.generate(), "SHA-256 of glib-2.90.3/COPYING")

    def test_the_sbom_says_when_its_checksums_were_taken(self) -> None:
        self.assert_passes(self.generate())
        signing = "The SHA-256 values of the files were taken before code signing."
        self.assertEqual(self.sbom()["creationInfo"]["comment"], signing)
        # A development build says more after it.
        (self.brew / "pcre2/.version").write_text("10.99")
        self.assert_passes(self.generate(release=False))
        self.assertTrue(self.sbom()["creationInfo"]["comment"].startswith(f"{signing} DEV build, not a release SBOM."))

    def test_dev_build_only_warns(self) -> None:
        (self.brew / "pcre2/.version").write_text("10.47_1")
        (self.brew / "pcre2/LICENCE.md").unlink()
        (self.brew / "pcre2/COPYING").write_text(PCRE2_POINTER)
        code, output = self.generate(release=False)
        self.assertEqual(code, 0, output)
        self.assertIn("WARNING: runtime licence texts: pcre2-COPYING only points to LICENCE", output)

    def test_dev_build_only_warns_about_a_changed_text(self) -> None:
        with (self.texts / "glib-2.90.3/COPYING").open("a") as fh:
            fh.write("x")
        self.edit_rows(lambda rows: rows[1:] + [["one column"]])
        (self.brew / "pcre2/share/doc").mkdir(parents=True)
        (self.brew / "pcre2/share/doc/LICENCE.md").write_text("other\n")
        code, output = self.generate(release=False)
        self.assertEqual(code, 0, output)
        self.assertIn("WARNING: runtime licence texts: texts.tsv", output)
        self.assertIn("SHA-256 of glib-2.90.3/COPYING", output)
        self.assertIn("expected 8 non-empty", output)

    def test_only_the_patched_plugin_is_called_patched(self) -> None:
        self.assert_passes(self.generate())
        for name, origin in self.origins().items():
            expected = mod.OWN_LIBRARIES.get(name, "Photon-patched (" if name == mod.PATCHED_LIBRARY else "Homebrew package ")
            self.assertTrue(origin.startswith(expected), (name, origin))
        self.assert_passes(self.check())
        # The stock applemedia, staged: nothing is patched.
        self.install_and_stage(mod.PATCHED_LIBRARY, b"stock code")
        self.assert_passes(self.generate())
        self.assertEqual([n for n, o in self.origins().items() if "patched" in o], [])
        self.assert_passes(self.check())

    def test_other_changed_plugin_fails(self) -> None:
        self.install_and_stage("libgstdtls.dylib", b"dtls code", b"other code")
        self.assert_fails(self.generate(), "libgstdtls.dylib is not the plugin of the bottle")

    def test_a_release_has_photons_own_builds(self) -> None:
        for name, package, library, own, homebrews in (
            ("libnice", "libnice", mod.LIBNICE, NICE_OPENSSL, NICE_GNUTLS),
            ("libintl", "gettext", "libintl.8.dylib", b"photon's libintl", b"homebrew's libintl"),
        ):
            for staged in (homebrews, own + b"another build\0"):
                with self.subTest(library, staged=staged):
                    self.install_own(name, package, library, own, homebrews, staged)
                    self.assert_fails(self.generate(), f"{library} is not the one that scripts/build/build-{name}-macos.sh made")
            # A development build may have Homebrew's. The SBOM says so, and the bundle check refuses it.
            self.install_own(name, package, library, own, homebrews, homebrews)
            self.assert_passes(self.generate(release=False))
            self.assertTrue(self.origins()[library].startswith(f"Homebrew package {package} "))
            self.assert_fails(self.check(), f"the SBOM does not say that {library} is Photon's build")
            self.install_own(name, package, library, own, homebrews)
        self.assert_passes(self.generate())
        self.assert_passes(self.check())

    def test_packages_whose_code_is_in_a_library(self) -> None:
        self.assert_passes(self.generate())
        document = self.sbom()
        packages = {p["SPDXID"]: p for p in document["packages"]}
        files = {f["SPDXID"]: f["fileName"].rpartition("/")[2] for f in document["files"]}
        found = {(files[r["spdxElementId"]], packages[r["relatedSpdxElement"]]["name"]) for r in document["relationships"] if r["relationshipType"] == "GENERATED_FROM"}
        self.assertEqual(found, {("libX11.6.dylib", "xtrans"), ("libX11.6.dylib", "xorgproto"), ("libxcb.1.dylib", "xcb-proto")})
        self.assertEqual(len(packages), len(table()) + 3)
        for name in ("xtrans-COPYING", "xorgproto-COPYING-x11proto", "xcb-proto-SOURCE-NOTICES.txt"):
            self.assertTrue((self.runtime / name).is_file(), name)

    def test_a_library_of_gnutls_fails(self) -> None:
        (self.app / "Contents/Frameworks/libgnutls.30.dylib").write_bytes(b"native")
        self.assert_fails(self.generate(), "staged runtime file has no SBOM package mapping: libgnutls.30.dylib")


class BundleCheckTest(Case):
    """Each test has its own copy of one generated app."""

    made: Path | None = None

    def fill(self) -> None:
        if BundleCheckTest.made is None:
            super().fill()
            self.assert_passes(self.generate())
            made = Path(tempfile.mkdtemp(prefix="photon-runtime-notices."))
            self.addClassCleanup(shutil.rmtree, made)
            BundleCheckTest.made = shutil.copytree(self.tmp, made / "made")
        else:
            shutil.copytree(BundleCheckTest.made, self.tmp, dirs_exist_ok=True)

    def test_pointer_only_text_fails(self) -> None:
        (self.runtime / "pcre2-LICENCE.md").unlink()
        (self.runtime / "pcre2-COPYING").write_text(PCRE2_POINTER)
        self.assert_fails(self.check(), "pcre2-COPYING only points to LICENCE", "no licence text for pcre2")

    def test_changed_missing_or_unknown_text_fails(self) -> None:
        path = self.runtime / "libusrsctp-SOURCE-NOTICES.txt"
        text = path.read_text(encoding="utf-8")
        path.write_text(text.replace("Cisco Systems", "Nobody"), encoding="utf-8")
        self.assert_fails(self.check(), f"{path.name} is not the text", "does not have 'by Cisco Systems, Inc.'")
        path.unlink()
        self.assert_fails(self.check(), f"libusrsctp.2.dylib needs {path.name}, which is missing")
        path.write_text(text, encoding="utf-8")
        (self.runtime / "libusrsctp-NOTICE").write_text("x\n")
        self.assert_fails(self.check(), "libusrsctp-NOTICE is not in texts.tsv")

    def test_plugin_notices_without_a_text_fail(self) -> None:
        path = self.runtime / mod.PLUGIN_NOTICES
        text = path.read_text(encoding="utf-8")
        start = text.index("Permission is hereby granted")
        path.write_text(text[:start] + text[text.index("\n=====", start) :], encoding="utf-8")
        self.assert_fails(self.check(), f"{mod.PLUGIN_NOTICES} is not the committed text")

    def test_a_library_of_another_version_than_its_texts_fails(self) -> None:
        path = self.runtime.parent / "gstreamer-runtime.spdx.json"
        for package, version, name in (("opus", "1.6.0", "opus-SOURCE-NOTICES.txt"), ("gstreamer", "1.28.11", mod.PLUGIN_MPL)):
            with self.subTest(package):
                document = self.sbom()
                before = path.read_text()
                next(p for p in document["packages"] if p["name"] == package)["versionInfo"] = version
                path.write_text(json.dumps(document))
                self.assert_fails(self.check(), f"{name} was taken from ", f"and the runtime has {version}")
                path.write_text(before)

    def test_wrong_word_about_a_patch_fails(self) -> None:
        path = self.runtime.parent / "gstreamer-runtime.spdx.json"
        for name, comment, error in (
            ("libgstdtls.dylib", "Photon-patched (x) from Homebrew package gstreamer 1", "calls libgstdtls.dylib Photon-patched"),
            (mod.PATCHED_LIBRARY, "Homebrew package gstreamer 1", f"does not say that {mod.PATCHED_LIBRARY} is"),
        ):
            with self.subTest(name):
                document = self.sbom()
                before = path.read_text()
                next(f for f in document["files"] if f["fileName"].endswith(name))["comment"] = comment
                path.write_text(json.dumps(document))
                self.assert_fails(self.check(), error)
                path.write_text(before)

    def record(self, name: str, content: bytes) -> None:
        """A file of the app that the SBOM has, as one of GStreamer's."""
        (self.app / name).parent.mkdir(parents=True, exist_ok=True)
        (self.app / name).write_bytes(content)
        path = self.runtime.parent / "gstreamer-runtime.spdx.json"
        document = self.sbom()
        like = next(f for f in document["files"] if f["fileName"].endswith("/libgstdtls.dylib"))
        document["files"].append({**like, "fileName": name})
        path.write_text(json.dumps(document))

    def test_a_plugin_is_curated_and_in_its_folder(self) -> None:
        curated, folder = "is not one of the curated plugins", "is a plugin outside Contents/PlugIns/gstreamer"
        for name, errors in (
            ("Contents/PlugIns/gstreamer/libgstfoo.dylib", [curated]),
            ("Contents/PlugIns/other/libgstfoo.dylib", [curated, folder]),
            ("Contents/PlugIns/other/libgstdtls.dylib", [folder]),
            ("Contents/PlugIns/gstreamer/more/libgstdtls.dylib", [folder]),
            ("Contents/Frameworks/libgstfoo.dylib", [curated, folder]),
            ("Contents/Frameworks/gstfoo.dylib", [curated, folder]),
            ("Contents/Resources/libgstfoo.dylib", [curated, folder]),
        ):
            with self.subTest(name):
                before = (self.runtime.parent / "gstreamer-runtime.spdx.json").read_text()
                self.record(name, mach_o(b"code"))
                self.assert_fails(self.check(), *(f"LICENCE CHECK FAILED: {name} {error}" for error in errors))
                (self.app / name).unlink()
                (self.runtime.parent / "gstreamer-runtime.spdx.json").write_text(before)
        self.assert_passes(self.check())

    def test_native_code_anywhere_in_the_app_is_recorded(self) -> None:
        for name, content in (
            ("Contents/Resources/helper", mach_o(b"code")),
            ("Contents/MacOS/other", b"\xca\xfe\xba\xbe\0\0\0\2"),
            ("Contents/Resources/deep/er/libx.a", b"!<arch>\nx"),
            ("Contents/Helpers/script", b"#!/bin/sh\n"),
        ):
            with self.subTest(name):
                (self.app / name).parent.mkdir(parents=True, exist_ok=True)
                (self.app / name).write_bytes(content)
                self.assert_fails(self.check(), f"{name} is not recorded in the SBOM")
                (self.app / name).unlink()
        (self.app / "Contents/Resources/text.txt").write_text("no native code\n")
        self.assert_passes(self.check())

    def test_libnice_with_gnutls_or_without_openssl_fails(self) -> None:
        path = self.app / "Contents/Frameworks" / mod.LIBNICE
        for code in (NICE_GNUTLS, NICE_OPENSSL + NICE_GNUTLS, b"\0_nice_agent_new\0"):
            with self.subTest(code):
                path.write_bytes(mach_o(code))
                self.assert_fails(self.check(), "libnice.10.dylib is not built with OpenSSL")

    def test_a_package_whose_code_is_in_a_library_must_be_named(self) -> None:
        path = self.runtime.parent / "gstreamer-runtime.spdx.json"
        before = path.read_text()

        def without_package(d: dict) -> None:
            d["packages"] = [p for p in d["packages"] if p["name"] != "xtrans"]

        def without_relation(d: dict) -> None:
            d["relationships"] = [r for r in d["relationships"] if r.get("relatedSpdxElement") != "SPDXRef-Package-xcb-proto"]

        def other_version(d: dict) -> None:
            next(p for p in d["packages"] if p["name"] == "xorgproto")["versionInfo"] = "2025.1"

        for change, words in ((without_package, "the SBOM does not have xtrans 1.6.0, whose code is in libX11.6.dylib"),
                              (without_relation, "the SBOM does not say that code of xcb-proto is in libxcb.1.dylib"),
                              (other_version, "the SBOM does not have xorgproto 2026.1")):
            with self.subTest(change.__name__):
                document = json.loads(before)
                change(document)
                path.write_text(json.dumps(document))
                self.assert_fails(self.check(), words)

    def test_notices_of_linux_system_files_fail(self) -> None:
        notices = REPO_ROOT / "packaging/flatpak/LINUX-SYSTEM-NOTICES.txt"
        common = self.runtime.parent / "THIRD-PARTY-NOTICES.txt"
        copy = self.runtime.parent / notices.name
        shutil.copy(notices, copy)
        self.assert_fails(self.check(), f"notices of the system files of a Linux program are in the app: {copy}")
        copy.unlink()
        self.assert_passes(self.check())
        common.write_text(common.read_text() + notices.read_text())
        self.assert_fails(self.check(), f"notices of the system files of a Linux program are in the app: {common}")

    def test_the_licences_of_the_plugins_count(self) -> None:
        self.assertIn(f"asked {self.app}\n", self.check()[1])
        (self.repo / "scripts/release/plugin_licences.py").write_text("raise SystemExit(1)\n")
        self.assert_fails(self.check(), "a plugin gives itself another licence, or none")

    def test_a_term_that_is_not_known_fails(self) -> None:
        path = self.runtime.parent / "gstreamer-runtime.spdx.json"
        before = path.read_text()
        for licence, bad in (
            ("GPL-3.0-or-later AND LGPL-2.1-or-later", True), ("GPL-2.0-or-later OR LGPL-3.0-or-later", True), ("(GPL-2.0-only)", True),
            ("AGPL-3.0-only", True), ("GPLv3", True), ("MIT GPL", True), ("MIT AND", True), ("NOASSERTION", True), ("", True), (None, True),
            ("LGPL-3.0-or-later", True), ("MIT WITH PCRE2-exception", True),
            ("LGPL-2.1-or-later OR MPL-1.1", False), ("BSD-2-Clause AND BSD-3-Clause", False), ("BSD-3-Clause WITH PCRE2-exception", False),
        ):
            with self.subTest(licence):
                document = json.loads(before)
                next(f for f in document["files"] if f["fileName"].endswith("libintl.8.dylib"))["licenseConcluded"] = licence
                path.write_text(json.dumps(document))
                if bad:
                    self.assert_fails(self.check(), f"libintl.8.dylib comes from gettext, which is {licence or 'without a licence'}")
                else:
                    self.assert_passes(self.check())
                if bad:  # the package beside its files; which licence a package has is another check
                    document = json.loads(before)
                    next(p for p in document["packages"] if p["name"] == "orc")["licenseDeclared"] = licence
                    path.write_text(json.dumps(document))
                    self.assert_fails(self.check(), f"has the package orc under {licence or 'no licence'}")

    def test_all_licences_of_the_table_and_the_lock_are_known(self) -> None:
        self.assert_passes(self.check())
        declared = {p["licenseDeclared"] for p in self.sbom()["packages"]}
        lock = json.loads((REPO_ROOT / "docs/licenses/gstreamer-macos-release-lock.json").read_text())
        self.assertEqual(declared, {r[2] for r in table()} | {p["licence"] for k, p in lock.get("built_in", {}).items() if k != "_comment"})

    def test_package_without_text_fails(self) -> None:
        (self.runtime / "libusrsctp-LICENSE.md").unlink()
        self.assert_fails(self.check(), "no licence text for libusrsctp")

    def test_libintl_without_lgpl_fails(self) -> None:
        (self.runtime / "gettext-COPYING.LIB").unlink()
        self.assert_fails(self.check(), "no licence text for gettext", "gettext-COPYING only points to COPYING.LIB, which is not there")

    def test_plugin_without_notices_fails(self) -> None:
        (self.runtime / mod.PLUGIN_NOTICES).unlink()
        self.assert_fails(self.check(), f"{mod.PLUGIN_LIBRARY} is bundled without {mod.PLUGIN_NOTICES}")

    def test_plugin_without_mpl_text_fails(self) -> None:
        (self.runtime / mod.PLUGIN_MPL).unlink()
        self.assert_fails(self.check(), f"{mod.PLUGIN_MPL} is missing")

    def test_crate_missing_from_the_notices_fails(self) -> None:
        for crate in (("no-such-crate", "1.2.3"), ("tokio", "1.0.0")):
            with self.subTest(crate=crate):
                self.write_plugin([*self.crates, crate])
                self.assert_fails(self.check(), f"the library has {crate[0]} {crate[1]}, which the list lacks")

    def test_crate_of_the_standard_library_without_notice_fails(self) -> None:
        self.write_plugin(self.crates, "", "/cargo/deps/hashbrown-0.17.1/src/lib.rs")
        self.assert_passes(self.check())
        self.write_plugin(self.crates, "", "/cargo/deps/gimli-0.99.0/src/lib.rs")
        self.assert_fails(self.check(), "has gimli 0.99.0 in its Rust standard library, which the notices lack")

    def test_plugin_that_names_no_crate_fails(self) -> None:
        self.write_plugin([])
        self.assert_fails(self.check(), "the library names no crate, so the list cannot be compared with it")

    def test_crate_from_git_without_notice_fails(self) -> None:
        self.write_plugin(self.crates, "", "/x/git/checkouts/evil-1/abc1234/evil/src/lib.rs")
        self.assert_fails(self.check(), "the library has evil, which the list lacks")

    def test_plugin_built_with_another_rust_fails(self) -> None:
        for commit, message in (
            ("0" * 40, f"no notices for the standard library of Rust commit {'0' * 40}"),
            # The record has this one, but the app's notices are for the other.
            (rust_std.commit_of(OTHER_RUST, ROWS), "is not the committed text with the standard library that is in"),
        ):
            with self.subTest(commit):
                self.write_plugin(self.crates, commit)
                self.assert_fails(self.check(), message, f"has the standard library of Rust commit {commit}")

    def test_plugin_notices_without_the_standard_library_fail(self) -> None:
        shutil.copy2(self.texts / mod.PLUGIN_NOTICES, self.runtime / mod.PLUGIN_NOTICES)
        self.assert_fails(self.check(), "and the notices are for none", "has gimli 0.34.0 in its Rust standard library")

    def test_missing_plugin_fails(self) -> None:
        self.plugin.unlink()
        self.assert_fails(self.check(), f"{mod.PLUGIN_LIBRARY} is not in the app")

    def test_other_rust_library_fails(self) -> None:
        path = self.app / "Contents/Frameworks/libgst0-1.0.0.dylib"
        path.write_bytes(b"\0/rustc/20ddd01716a87c0fcf06ae4752d85a4abc15bcdf/library/std/src/io.rs\0")
        self.assert_fails(self.check(), "libgst0-1.0.0.dylib contains Rust code")


class UnitedTreeTest(unittest.TestCase):
    """What Cargo unites for one plugin counts for the RTP plugin too, although its own tree lacks it."""

    TREE = """\
0 gst-plugin-other v0.15.4 (/src/other)
1 tokio v1.54.1
2 mio v1.2.5
3 libc v0.2.191
1 aws v1.0.0

0 gst-plugin-rtp v0.15.4 (/src/net/rtp)
1 glib v0.22.11 (https://github.com/gtk-rs/gtk-rs-core?branch=0.22#33d328cf)
1 thiserror-impl v2.0.21 (proc-macro)
1 toml v1.2.1+spec-1.1.0
1 tokio v1.54.1 (*)
"""

    def setUp(self) -> None:
        self.tmp = Path(tempfile.mkdtemp(prefix="photon-runtime-notices."))
        self.addCleanup(shutil.rmtree, self.tmp)

    def test_crates_below_the_plugin(self) -> None:
        found = mod.crates_below_plugin(self.TREE)
        self.assertEqual({c for c, _ in found}, {"gst-plugin-rtp", "glib", "thiserror-impl", "toml", "tokio", "mio", "libc"})
        self.assertEqual(found[("tokio", "1.54.1")], "direct")
        self.assertEqual(found[("mio", "1.2.5")], "registry")

    def test_unite_adds_the_registry_crates(self) -> None:
        manifest = self.tmp / "Cargo.toml"
        manifest.write_text("[package]\n")
        mod.unite(self.TREE, manifest)
        text = manifest.read_text()
        self.assertIn('package = "mio"\nversion = "=1.2.5"\ndefault-features = false', text)
        for crate in ("glib", "tokio", "aws"):  # git, a dependency already, not below the plugin
            self.assertNotIn(f'"{crate}"', text)

    def test_notices_without_a_united_crate_fail(self) -> None:
        notices = self.tmp / "notices.txt"
        listed = [f"  - {c} {v} <https://x.invalid>" for c, v in mod.crates_below_plugin(self.TREE)]
        notices.write_text("\n".join(listed) + "\n")
        self.assertEqual(mod.check_tree(self.TREE, notices), [])
        notices.write_text("\n".join(line for line in listed if " mio " not in line) + "\n")
        self.assertEqual(len(mod.check_tree(self.TREE, notices)), 1)


class CommittedFilesTest(unittest.TestCase):
    """The committed texts are for the locked versions, so a pin bump without new texts fails here."""

    def setUp(self) -> None:
        self.rows, self.problems = mod.load_texts(mod.TEXTS_DIR / "texts.tsv")

    def test_texts_match_the_runtime_table(self) -> None:
        self.assertEqual(self.problems, [])
        packages = {row[0]: row for row in table()}
        packages |= {k: [k, p["version"], p["licence"], p["url"], p["sha256"]] for k, p in mod.built_in(mod.RELEASE_LOCK).items()}
        gstreamer = json.loads(mod.RELEASE_LOCK.read_text())["bottles"]["gstreamer"]["version"]
        for text in self.rows:
            with self.subTest(text=text.file_name):
                if text.package == mod.PLUGIN:
                    self.assertEqual(text.version, gstreamer)
                    self.assertIn(f"gst-plugins-rs-gstreamer-{gstreamer}.tar", text.archive)
                    self.assertIn(
                        f"\nSource: {text.archive}\nSource SHA-256: {text.archive_sha256}\n",
                        (mod.TEXTS_DIR / mod.PLUGIN_NOTICES).read_text(encoding="utf-8"),
                    )
                    continue
                row = packages[text.package]
                self.assertEqual(text.version, mod.without_revision(row[1]))
                if text.member == "(the file itself)":
                    self.assertEqual(text.archive_sha256, text.sha256)
                    continue
                self.assertEqual((text.archive, text.archive_sha256), (row[3], row[4]))

    def test_the_lock_has_the_recipes_of_the_own_builds(self) -> None:
        recipes = json.loads(mod.RELEASE_LOCK.read_text())["rebuilt_libraries"]
        recipes.pop("_comment")
        self.assertEqual({r["library"] for r in recipes.values()}, set(mod.OWN_LIBRARIES))
        for name, recipe in recipes.items():
            with self.subTest(name):
                script = (REPO_ROOT / recipe["built_by"]).read_text()
                pins = dict(re.findall(r'^([A-Z0-9_]+)="([^"]*)"$', script, re.MULTILINE))
                source = recipe["source"]
                self.assertEqual(recipe["library"], pins["LIBRARY"])
                self.assertEqual(mod.OWN_LIBRARIES[recipe["library"]], f"Photon's build ({recipe['built_by']}) of ")
                self.assertEqual(recipe["patches"], [])
                self.assertEqual((source["version"], source["sha256"]), (pins["VERSION"], pins["TARBALL_SHA256"]))
                tarball = pins["TARBALL"].replace("$VERSION", pins["VERSION"])
                self.assertEqual(source["url"], pins["TARBALL_URL"].replace("$TARBALL", tarball))
                (row,) = [r for r in table() if r[0] == source["package"]]
                self.assertEqual((row[1], row[3], row[4]), (source["version"], source["url"], source["sha256"]))

    def test_nothing_in_the_table_has_a_gpl_term(self) -> None:
        self.assertEqual([r[0] for r in table() if re.search(r"(?<!L)GPL", r[2])], [])

    def test_every_committed_text_is_required(self) -> None:
        self.assertEqual({t.file_name for t in self.rows if t.path is not None}, set(mod.REQUIRED))
        paths = {t.path for t in self.rows if t.path is not None}
        there = {p for p in mod.TEXTS_DIR.rglob("*") if p.is_file() and p.name != "texts.tsv"}
        self.assertEqual(there, paths)

    def test_the_record_has_a_row_for_every_package(self) -> None:
        record = (REPO_ROOT / "docs/licenses/gstreamer-macos.md").read_text(encoding="utf-8")
        record = record.partition("## Source files checked")[2].partition("\n## ")[0]
        for package, version, *_ in table():
            self.assertIn(f"\n| {package} | {mod.without_revision(version)} |", record)

    def test_flatpak_and_app_have_the_same_plugin(self) -> None:
        """Both take its holders from the same rows, so those have to be for the version that each lists."""
        listed = re.findall(r"^  - gst-plugin-rtp (\S+)", mod.read(mod.TEXTS_DIR / mod.PLUGIN_NOTICES), re.M)
        linux = (REPO_ROOT / "docs/licenses/gstreamer-linux-runtime.tsv").read_text(encoding="utf-8")
        self.assertEqual(set(listed), set(re.findall(r"^gst-plugin-rtp\t(\S+)", linux, re.M)))
        self.assertEqual(set(listed), {r.version for r in ROWS if r.crate == "gst-plugin-rtp"})

    def test_plugin_notices_have_no_placeholder(self) -> None:
        checker = REPO_ROOT / "scripts/release/check-third-party-notices.py"
        subprocess.run([sys.executable, str(checker), str(mod.TEXTS_DIR / mod.PLUGIN_NOTICES)], check=True)


if __name__ == "__main__":
    unittest.main()
