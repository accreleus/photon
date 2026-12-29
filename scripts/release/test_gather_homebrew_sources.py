#!/usr/bin/env python3
"""Tests for scripts/release/gather_homebrew_sources.py with a made-up Homebrew: nothing is downloaded.

`brew` and `curl` are stand-ins that serve files of a temporary folder. The lock's pins are checked against the
runtime table and the scripts at the end.
"""
from __future__ import annotations

import hashlib
import json
import os
import re
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
LOCK, TABLE = "docs/licenses/gstreamer-macos-release-lock.json", "docs/licenses/gstreamer-macos-runtime.tsv"
SCRIPTS = ("scripts/release/gather_homebrew_sources.py", "scripts/release/cache-gitlab-sources.sh")
BREW = """#!/bin/bash
set -e
case "$1" in
    --prefix) echo "$T/opt/$2" ;;
    --repository) echo "$T/core" ;;
    formula) echo "$T/core/Formula/$2.rb" ;;
    fetch) mkdir -p "$HOMEBREW_CACHE/downloads"; shift 3; for p in "$@"; do cp "$T/web/$p"* "$HOMEBREW_CACHE/downloads/"; done ;;
    *) echo "brew $*?" >&2; exit 1 ;;
esac
"""
CURL = """#!/bin/bash
while [[ $# -gt 0 ]]; do case "$1" in https://*) url="$1" ;; -o) out="$2"; shift ;; esac; shift; done
cp "$T/web/${url##*/}" "$out"
"""


def sha(text: str) -> str:
    return hashlib.sha256(text.encode()).hexdigest()


class GatherTest(unittest.TestCase):
    def setUp(self) -> None:
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.t = Path(folder.name).resolve()
        self.repo, self.out = self.t / "photon", self.t / "out"
        for name in SCRIPTS:
            (self.repo / name).parent.mkdir(parents=True, exist_ok=True)
            shutil.copy2(ROOT / name, self.repo / name)
        for name, text in (("brew", BREW), ("curl", CURL)):
            self.write(f"bin/{name}", text).chmod(0o755)
        self.lock = {
            "bottles": {"gstreamer": {"tag": "arm64_tahoe"}},
            "rebuilt_libraries": {"_comment": "x", "libnice": {"source": {"package": "libnice"}}},
            "formulae": {"_comment": "x"},
            "built_in": {"_comment": "x", "xtrans": {"url": "https://example.invalid/xtrans-1.tar.xz", "sha256": sha("xtrans"), "into": []}},
        }
        self.write("web/xtrans-1.tar.xz", "xtrans")
        self.rows, self.licences = {}, {}
        self.package("libnice")  # Photon's build: a formula with a licence, and no pin
        del self.lock["formulae"]["libnice"]
        self.write("core/Patches/glib/a.diff", "patch")
        self.package("glib", '  patch do\n    file "Patches/glib/a.diff"\n  end\n', {"Patches/glib/a.diff": sha("patch")})
        self.package("opus", f'  resource "x" do\n    sha256 "{sha("resource")}"\n  end\n  patch :DATA\n')
        self.write("web/opus-resource", "resource")

    def write(self, name: str, text: str) -> Path:
        path = self.t / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text)
        return path

    def package(self, name: str, more: str = "", patches: dict | None = None) -> None:
        self.write(f"web/{name}-1.tar.gz", f"source of {name}")
        self.rows[name] = sha(f"source of {name}")
        formula = f'class X < Formula\n  license "MIT"\n  url "https://example.invalid/{name}-1.tar.gz"\n  sha256 "{self.rows[name]}"\n{more}end\n'
        self.write(f"opt/{name}/.brew/{name}.rb", formula)
        self.write(f"opt/{name}/INSTALL_RECEIPT.json", '{"poured_from_bottle": true}')
        # homebrew/core has gone on: another line, and the block of bottles.
        bottle = f'  bottle do\n    sha256 cellar: :any, arm64_tahoe:   "{sha("bottle " + name)}"\n    sha256 arm64_sequoia: "{sha("other")}"\n  end\n'
        self.write(f"core/Formula/{name}.rb", formula.replace("end\n", bottle + "  deny_network_access!\nend\n") if not more else formula + bottle)
        self.lock["formulae"][name] = {"bottle_sha256": sha("bottle " + name), "formula_sha256": sha(formula)} | ({"patches": patches} if patches else {})

    def run_it(self) -> tuple[int, str]:
        self.write(f"photon/{LOCK}", json.dumps(self.lock))
        self.write(f"photon/{TABLE}", "# x\n" + "".join(f"{k}\t1\t{self.licences.get(k, 'MIT')}\thttps://example.invalid/{k}\t{v}\n" for k, v in self.rows.items()))
        shutil.rmtree(self.out, ignore_errors=True)
        ran = subprocess.run(["python3", "-B", self.repo / SCRIPTS[0], self.out], text=True, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                             env={**os.environ, "T": str(self.t), "PATH": f"{self.t}/bin:{os.environ['PATH']}"})
        return ran.returncode, ran.stdout

    def refused(self, words: str) -> None:
        status, text = self.run_it()
        self.assertEqual(status, 1, text)
        self.assertIn(words, text)

    def test_the_formula_of_the_bottle_is_taken(self) -> None:
        status, text = self.run_it()
        self.assertEqual(status, 0, text)
        there = sorted(p.relative_to(self.out).as_posix() for p in self.out.rglob("*") if p.is_file())
        self.assertEqual(there, ["built-in/xtrans-1.tar.xz", "homebrew-cache/downloads/glib-1.tar.gz", "homebrew-cache/downloads/opus-1.tar.gz",
                                 "homebrew-cache/downloads/opus-resource", "homebrew-formulae/Patches/glib/a.diff",
                                 "homebrew-formulae/glib.rb", "homebrew-formulae/opus.rb"])
        for name in ("glib", "opus"):
            self.assertEqual((self.out / f"homebrew-formulae/{name}.rb").read_text(), (self.t / f"opt/{name}/.brew/{name}.rb").read_text())
            self.assertNotIn("bottle do", (self.out / f"homebrew-formulae/{name}.rb").read_text())

    def test_no_formula_in_the_package(self) -> None:
        (self.t / "opt/opus/.brew/opus.rb").unlink()
        self.refused("opus has no .brew/opus.rb")

    def test_a_package_that_was_built_here(self) -> None:
        for receipt in ('{"poured_from_bottle": false}', "{}", None):
            with self.subTest(receipt):
                path = self.write("opt/opus/INSTALL_RECEIPT.json", receipt or "")
                if receipt is None:
                    path.unlink()
                self.refused("opus: its receipt does not say that it was poured from a bottle")

    def test_another_formula_bottle_or_patch(self) -> None:
        formula = (self.t / "opt/opus/.brew/opus.rb").read_text()
        self.write("opt/opus/.brew/opus.rb", formula + "\n")
        self.refused("opus: the formula in the installed package is")
        self.write("opt/opus/.brew/opus.rb", formula)
        core = (self.t / "core/Formula/opus.rb").read_text()
        for changed in (core.replace(sha("bottle opus"), sha("rebuilt")), core.replace("bottle do", "livecheck do")):
            self.write("core/Formula/opus.rb", changed)
            self.refused("opus: homebrew/core names the bottle")
        self.write("core/Formula/opus.rb", core)
        self.write("core/Patches/glib/a.diff", "another")
        self.refused("Patches/glib/a.diff is missing in homebrew/core or has not")
        self.write("core/Patches/glib/a.diff", "patch")
        del self.lock["formulae"]["glib"]["patches"]
        self.refused("glib: the formula names the patches ['Patches/glib/a.diff'], the lock has []")

    def test_a_patch_of_another_kind(self) -> None:
        self.package("opus", '  patch "https://example.invalid/x.diff"\n')
        self.refused("opus: a patch of a kind that this script does not know")

    def relicense(self, name: str, words: str) -> None:
        path = self.t / f"opt/{name}/.brew/{name}.rb"
        text = re.sub(r"  license (.|\n)*?\n  url", lambda _: f"  {words}\n  url", path.read_text())
        path.write_text(text)
        if name in self.lock["formulae"]:
            self.lock["formulae"][name]["formula_sha256"] = sha(text)

    def test_the_licence_of_the_table_is_that_of_the_formula(self) -> None:
        both = 'license all_of: [\n    "GPL-3.0-or-later",\n    "MIT", # the library\n  ]'
        for name in ("opus", "libnice"):  # from a bottle, and Photon's build
            for words, theirs in (('license "GPL-3.0-or-later"', "GPL-3.0-or-later"), (both, "GPL-3.0-or-later AND MIT"),
                                  ('license any_of: ["GPL-2.0-only", "MIT"]', "GPL-2.0-only OR MIT")):
                with self.subTest(name, words=words):
                    self.relicense(name, words)
                    self.refused(f"{name}: the formula's licence is {theirs}, the runtime table has MIT")
            self.relicense(name, 'license "MIT"')
        self.assertEqual(self.run_it()[0], 0)
        self.licences["opus"] = "MIT AND BSD-3-Clause"
        self.refused("opus: the formula's licence is MIT, the runtime table has MIT AND BSD-3-Clause")

    def test_a_licence_of_another_form(self) -> None:
        formula = self.t / "opt/opus/.brew/opus.rb"
        before = formula.read_text()
        for words in ("license :cannot_represent", 'license "MIT" => { with: "X" }', 'license all_of: ["MIT", { any_of: ["GPL-2.0-only", "MIT"] }]',
                      '# license "MIT"', "# none"):
            with self.subTest(words):
                self.relicense("opus", words)
                self.refused("opus: the formula has no licence in a form that this script knows")
                formula.write_text(before)

    def test_a_named_exception_holds_for_these_licences_only(self) -> None:
        self.package("gettext")
        gettext = 'license all_of: [\n    "GPL-3.0-or-later",\n    "LGPL-2.1-or-later", # libintl, libasprintf\n  ]'
        self.relicense("gettext", gettext)
        self.licences["gettext"] = "LGPL-2.1-or-later"
        self.assertEqual(self.run_it()[0], 0)
        self.licences["gettext"] = "LGPL-2.0-or-later"
        self.refused("gettext: the formula's licence is")
        self.licences["gettext"] = "LGPL-2.1-or-later"
        self.relicense("gettext", 'license "GPL-3.0-or-later"')
        self.refused("gettext: the formula's licence is GPL-3.0-or-later, the runtime table has LGPL-2.1-or-later")

    def test_a_missing_download(self) -> None:
        (self.t / "web/opus-resource").unlink()
        self.refused(f"not among the downloads: {sha('resource')} of opus")

    def test_a_source_that_only_the_table_names(self) -> None:
        self.rows["opus"] = sha("another archive")
        self.refused(f"not among the downloads: {sha('another archive')} of opus")

    def test_a_built_in_package_with_another_sum(self) -> None:
        self.write("web/xtrans-1.tar.xz", "changed")
        self.refused("xtrans-1.tar.xz is")

    def test_table_and_pins_differ(self) -> None:
        self.rows["orc"] = sha("orc")
        self.refused("differ: orc")
        del self.rows["orc"], self.rows["opus"]
        self.refused("differ: opus")


class CommittedLockTest(unittest.TestCase):
    def setUp(self) -> None:
        self.lock = json.loads((ROOT / LOCK).read_text(encoding="utf-8"))
        self.table = {r.split("\t")[0]: r.split("\t") for r in (ROOT / TABLE).read_text(encoding="utf-8").splitlines() if r and r[0] != "#"}

    def test_pins(self) -> None:
        pins = {k: v for k, v in self.lock["formulae"].items() if k != "_comment"}
        own = {r["source"]["package"] for k, r in self.lock["rebuilt_libraries"].items() if k != "_comment"}
        self.assertEqual(set(pins) | own, set(self.table))
        self.assertFalse(set(pins) & own)
        for name, pin in pins.items():
            for value in (pin["bottle_sha256"], pin["formula_sha256"], *pin.get("patches", {}).values()):
                self.assertRegex(value, r"^[0-9a-f]{64}$", name)
        # The one bundled bottle whose formula takes a patch from homebrew/core.
        self.assertEqual({k: list(v["patches"]) for k, v in pins.items() if "patches" in v}, {"glib": ["Patches/glib/hardcoded-paths.diff"]})
        for name, bottle in self.lock["bottles"].items():
            self.assertEqual(pins[name]["bottle_sha256"], bottle["sha256"], name)

    def test_built_in(self) -> None:
        built_in = {k: v for k, v in self.lock["built_in"].items() if k != "_comment"}
        self.assertFalse(set(built_in) & set(self.table))
        for name, pin in built_in.items():
            self.assertEqual(set(pin), {"version", "licence", "url", "sha256", "into", "how", "known_by"}, name)
            self.assertIn(f"/{name}-{pin['version']}.tar.", pin["url"])
            self.assertNotRegex(pin["licence"], r"(?<!L)GPL")

    def test_both_workflows_use_the_script(self) -> None:
        for name in ("alpha-release.yml", "release.yml"):
            text = (ROOT / ".github/workflows" / name).read_text(encoding="utf-8")
            self.assertIn('scripts/release/gather_homebrew_sources.py "$SRC"', text, name)
            self.assertIsNone(re.search(r"brew formula", text), name)


if __name__ == "__main__":
    unittest.main()
