#!/usr/bin/env python3
"""Tests for scripts/release/runtime_notices.py and its two callers, without a build.

The generator and the bundle check run for real, against a made-up Homebrew: a `brew` on PATH that
answers `--prefix` and `list --versions` from a temporary directory.
"""
from __future__ import annotations

import csv
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(REPO_ROOT / "scripts" / "release"))

import runtime_notices as mod  # noqa: E402

TABLE = REPO_ROOT / "docs" / "licenses" / "gstreamer-macos-runtime.tsv"
COPIED = (
    "scripts/release/generate-gstreamer-sbom.sh",
    "scripts/release/check-macos-bundle-licences.sh",
    "scripts/release/runtime_notices.py",
    "scripts/build/stage-gstreamer-macos.sh",
    "docs/licenses/gstreamer-macos-runtime.tsv",
    "docs/licenses/gstreamer-macos-release-lock.json",
)
BSD = "Copyright (c) 2001 A Holder\n\nRedistribution and use in source and binary forms, with or without\nmodification, are permitted.\n"
LGPL = "                  GNU LESSER GENERAL PUBLIC LICENSE\n                       Version 2.1, February 1999\n\n  TERMS AND CONDITIONS FOR COPYING, DISTRIBUTION AND MODIFICATION\n"
# PCRE2 10.47's COPYING, in full.
PCRE2_POINTER = "PCRE2 LICENCE\n\nPlease see the file LICENCE in the PCRE2 distribution for licensing details.\n\nEnd\n"
BREW = """#!/bin/bash
case "$1" in
    --prefix) echo "$FAKE_BREW/$2" ;;
    list) if [[ $# -eq 3 ]]; then echo "$3 $(cat "$FAKE_BREW/$3/.version")"; fi ;;
esac
"""


def table() -> list[list[str]]:
    with TABLE.open(encoding="utf-8", newline="") as fh:
        return [r for r in csv.reader(fh, delimiter="\t") if r and not r[0].startswith("#")]


class Case(unittest.TestCase):
    def setUp(self) -> None:
        self.tmp = Path(tempfile.mkdtemp(prefix="photon-runtime-notices."))
        self.addCleanup(shutil.rmtree, self.tmp)
        self.repo = self.tmp / "repo"
        for name in COPIED:
            (self.repo / name).parent.mkdir(parents=True, exist_ok=True)
            shutil.copy2(REPO_ROOT / name, self.repo / name)
        self.texts = self.repo / "packaging" / "licenses" / "gstreamer-macos"
        shutil.copytree(mod.TEXTS_DIR, self.texts)
        self.brew = self.tmp / "brew"
        for package, version, licence, *_ in table():
            prefix = self.brew / package
            prefix.mkdir(parents=True)
            (prefix / ".version").write_text(version)
            if package == "pcre2":
                (prefix / "LICENCE.md").write_text(BSD)
            elif package != "glib":
                (prefix / "COPYING").write_text(LGPL if "LGPL" in licence else BSD)
            (prefix / "AUTHORS").write_text(f"The authors of {package}\n")
        # gettext installs the GPL text only.
        (self.brew / "gettext/COPYING").write_text("TERMS AND CONDITIONS FOR COPYING\n")
        self.app = self.tmp / "Photon.app"
        contents = self.app / "Contents"
        for folder in ("Frameworks", "PlugIns/gstreamer", "Helpers", "Resources/ThirdPartyLicenses"):
            (contents / folder).mkdir(parents=True)
        for name in ("libpcre2-8.0.dylib", "libintl.8.dylib", "libusrsctp.2.dylib"):
            (contents / "Frameworks" / name).write_bytes(b"native")
        for i in range(40):
            (contents / f"Frameworks/libgst{i}-1.0.0.dylib").write_bytes(b"native")
        plugins = self.brew / "gstreamer/lib/gstreamer-1.0"
        plugins.mkdir(parents=True)
        self.crates = [("tokio", "1.54.1"), ("rtp-types", "0.2.0")]
        self.plugin = contents / "PlugIns/gstreamer" / mod.PLUGIN_LIBRARY
        self.write_plugin(self.crates)
        for name in ("THIRD-PARTY-NOTICES.txt", "GStreamer-macOS.md"):
            (contents / "Resources/ThirdPartyLicenses" / name).write_text("text\n")
        self.runtime = contents / "Resources/ThirdPartyLicenses/runtime"
        self.bin = self.tmp / "bin"
        self.bin.mkdir()
        (self.bin / "brew").write_text(BREW)
        (self.bin / "brew").chmod(0o755)

    def write_plugin(self, crates: list[tuple[str, str]], rust: str = "") -> None:
        rust = rust or mod.RUST_STD_RE.findall(mod.read(mod.TEXTS_DIR / mod.PLUGIN_NOTICES))[0]
        paths = f"/rustc/{rust}/library/std/src/io.rs" + "".join(
            f"/build/registry/src/index.crates.io-1949cf8c6b5b557f/{c}-{v}/src/lib.rsoops" for c, v in crates
        )
        data = b"\xcf\xfa\xed\xfe\0" + paths.encode() + b"\0\xff"
        self.plugin.write_bytes(data)
        (self.brew / "gstreamer/lib/gstreamer-1.0" / mod.PLUGIN_LIBRARY).write_bytes(data)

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
        self.assert_passes(self.check())
        names = {f.name for f in self.runtime.iterdir()}
        self.assertIn("pcre2-LICENCE.md", names)
        self.assertIn("libusrsctp-COPYING", names)
        self.assertIn("libnice-AUTHORS", names)
        self.assertIn(mod.PLUGIN_NOTICES, names)
        self.assertIn("GNU LESSER GENERAL PUBLIC LICENSE", (self.runtime / "gettext-libintl-COPYING.LIB").read_text())
        self.assertIn("Mozilla Public License Version 2.0", (self.runtime / mod.PLUGIN_MPL).read_text())

    def test_pointer_only_text_fails(self) -> None:
        (self.brew / "pcre2/LICENCE.md").unlink()
        (self.brew / "pcre2/COPYING").write_text(PCRE2_POINTER)
        self.assert_fails(self.generate(), "pcre2-COPYING only points to LICENCE, which is not there")

    def test_pointer_beside_its_target_passes(self) -> None:
        (self.brew / "pcre2/COPYING").write_text(PCRE2_POINTER)
        self.assert_passes(self.generate())

    def test_missing_licence_fails(self) -> None:
        (self.brew / "pcre2/LICENCE.md").unlink()
        self.assert_fails(self.generate(), "no licence text for pcre2")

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

    def test_text_for_another_version_fails(self) -> None:
        tsv = self.texts / "texts.tsv"
        tsv.write_text(tsv.read_text(encoding="utf-8").replace("glib\t2.90.3\t", "glib\t2.88.3\t"), encoding="utf-8")
        self.assert_fails(self.generate(), "glib-COPYING was taken from glib 2.88.3")

    def test_changed_text_fails(self) -> None:
        with (self.texts / "glib-2.90.3/COPYING").open("a") as fh:
            fh.write("x")
        self.assert_fails(self.generate(), "SHA-256 of glib-2.90.3/COPYING")

    def test_dev_build_only_warns(self) -> None:
        (self.brew / "pcre2/.version").write_text("10.47_1")
        (self.brew / "pcre2/LICENCE.md").unlink()
        (self.brew / "pcre2/COPYING").write_text(PCRE2_POINTER)
        code, output = self.generate(release=False)
        self.assertEqual(code, 0, output)
        self.assertIn("WARNING: runtime licence texts: pcre2-COPYING only points to LICENCE", output)


class BundleCheckTest(Case):
    def setUp(self) -> None:
        super().setUp()
        self.assert_passes(self.generate())

    def test_pointer_only_text_fails(self) -> None:
        (self.runtime / "pcre2-LICENCE.md").unlink()
        (self.runtime / "pcre2-COPYING").write_text(PCRE2_POINTER)
        self.assert_fails(self.check(), "pcre2-COPYING only points to LICENCE", "no licence text for pcre2")

    def test_package_without_text_fails(self) -> None:
        (self.runtime / "libusrsctp-COPYING").unlink()
        self.assert_fails(self.check(), "no licence text for libusrsctp")

    def test_libintl_without_lgpl_fails(self) -> None:
        (self.runtime / "gettext-libintl-COPYING.LIB").unlink()
        self.assert_fails(self.check(), "gettext is GPL-3.0-or-later AND LGPL-2.1-or-later, and no LGPL text")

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
                self.assert_fails(self.check(), f"contains {crate[0]} {crate[1]}, which")

    def test_plugin_that_names_no_crate_fails(self) -> None:
        self.write_plugin([])
        self.assert_fails(self.check(), f"{mod.PLUGIN_LIBRARY} names no crate")

    def test_plugin_built_with_another_rust_fails(self) -> None:
        self.write_plugin(self.crates, rust="0" * 40)
        self.assert_fails(self.check(), f"standard library of Rust commit {'0' * 40}")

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

    def test_texts_match_the_runtime_table(self) -> None:
        packages = {row[0]: row for row in table()}
        gstreamer = json.loads(mod.RELEASE_LOCK.read_text())["bottles"]["gstreamer"]["version"]
        for text in mod.load_texts(mod.TEXTS_DIR / "texts.tsv"):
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
                self.assertEqual((text.archive, text.archive_sha256), (row[3], row[4]))

    def test_plugin_notices_have_no_placeholder(self) -> None:
        checker = REPO_ROOT / "scripts/release/check-third-party-notices.py"
        subprocess.run([sys.executable, str(checker), str(mod.TEXTS_DIR / mod.PLUGIN_NOTICES)], check=True)

    def test_crate_names_in_a_binary(self) -> None:
        registry, git = mod.crates_in_binary(
            b"x/registry/src/index.crates.io-1949cf8c6b5b557f/parking_lot_core-0.9.12/src/a.rs\xff"
            b"/registry/src/index.crates.io-1949cf8c6b5b557f/time-0.3.55+wasi-1.0/src/b.rs"
            b"/git/checkouts/gstreamer-rs-66ec26b38a5f7ca5/725dd16/gstreamer-audio/src/caps.rs"
            b"/git/checkouts/gtk-rs-core-35cb1a5a363f4187/33d328c/glib/sys/src/lib.rs"
        )
        self.assertEqual(registry, {("parking_lot_core", "0.9.12"), ("time", "0.3.55+wasi-1.0")})
        self.assertEqual(git, {"gstreamer-audio", "glib-sys"})


if __name__ == "__main__":
    unittest.main()
