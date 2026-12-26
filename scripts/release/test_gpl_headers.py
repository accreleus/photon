#!/usr/bin/env python3
"""Tests for scripts/release/gpl_headers.py with small archives, and a look at the committed list."""
from __future__ import annotations

import hashlib
import io
import json
import re
import shutil
import subprocess
import sys
import tarfile
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
SCRIPT, LIST = "scripts/release/gpl_headers.py", "docs/licenses/gstreamer-macos-gpl-files.tsv"
GPL = "/* under the terms of the GNU General Public\n * License */\n"
LGPL = "/* under the terms of the GNU Lesser General Public License, LGPL-2.1-or-later */\n"


def sha(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


class ScanTest(unittest.TestCase):
    def setUp(self) -> None:
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.repo, self.source = Path(folder.name) / "photon", Path(folder.name) / "source"
        for name in (SCRIPT, "scripts/build/compiled_files.py"):
            (self.repo / name).parent.mkdir(parents=True, exist_ok=True)
            shutil.copy2(ROOT / name, self.repo / name)
        self.lock = {"rebuilt_libraries": {"_comment": "x"}, "patched_plugins": {"_comment": "x"}, "built_in": {"_comment": "x"}}
        self.table: dict[str, str] = {}
        self.rows = ["glib\ttools/*\t-\ta tool\n"]
        self.glib = {"a.c": LGPL, "tools/a.sh": GPL}
        self.archive("glib", self.glib)
        self.lock["built_in"]["xtrans"] = {"sha256": self.archive("xtrans", {"a.c": LGPL}, "built-in")}
        self.lock["patched_plugins"]["applemedia"] = {"source": {"package": "gst-plugins-bad", "sha256": self.archive(
            "gst-plugins-bad", {"a.c": LGPL}, "photon-applemedia/third_party/build/cache")}}

    def archive(self, name: str, files: dict[str, str | bytes], where: str = "homebrew-cache/downloads") -> str:
        path = self.source / where / f"{name}-1.tar.gz"
        path.parent.mkdir(parents=True, exist_ok=True)
        with tarfile.open(path, "w:gz") as tar:
            for file, text in files.items():
                data = text if isinstance(text, bytes) else text.encode()
                member = tarfile.TarInfo(f"{name}-1/{file}")
                member.size = len(data)
                tar.addfile(member, io.BytesIO(data))
        if where.startswith("homebrew"):
            self.table[name] = sha(path.read_bytes())
        return sha(path.read_bytes())

    def run_it(self, *more: str) -> tuple[int, str]:
        licences = self.repo / "docs/licenses"
        licences.mkdir(parents=True, exist_ok=True)
        (licences / "gstreamer-macos-release-lock.json").write_text(json.dumps(self.lock))
        (licences / "gstreamer-macos-runtime.tsv").write_text("# x\n" + "".join(f"{k}\t1\tMIT\tx\t{v}\n" for k, v in self.table.items()))
        (self.repo / LIST).write_text("# x\n" + "".join(self.rows))
        ran = subprocess.run([sys.executable, "-B", self.repo / SCRIPT, *more, self.source], text=True, stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
        return ran.returncode, ran.stdout

    def refused(self, words: str) -> None:
        status, text = self.run_it()
        self.assertEqual(status, 1, text)
        self.assertIn(words, text)

    def test_every_file_has_its_row(self) -> None:
        out = self.source.parent / "found.tsv"
        status, text = self.run_it("--list", str(out))
        self.assertEqual(status, 0, text)
        self.assertIn("==> 3 archives: 1 files name the GPL, each in the list. The app has something of 0 of them", text)
        self.assertIn("glib: 2 files, 0 of them no text, 1 reported", text)
        self.assertRegex(out.read_text(), r"^glib\ttools/a\.sh\tno\ta tool\t.*gnu general public license")

    def test_a_file_without_a_row(self) -> None:
        for name, text in (("b.c", GPL), ("README", "Parts are GPL."), ("b.h", "// SPDX-License-Identifier: GPL-2.0-only\n"), ("x.tar.gz", b"\0")):
            with self.subTest(name):
                self.archive("glib", self.glib | {name: text})
                self.refused(f"glib: {name} has no row in the list")
        self.rows.append("*\ttools/a.sh\t-\tagain\n")
        self.archive("glib", self.glib)
        self.refused("glib: tools/a.sh has 2 rows in the list")

    def test_a_row_without_a_file_or_a_reason(self) -> None:
        self.rows.append("glib\tgone.c\t-\ta tool\n")
        self.refused("glib: no file matches the row gone.c")
        self.rows[-1] = "glib\ttools/a.sh\t-\t\n"
        self.refused("a row without its four cells")

    def test_a_file_that_the_app_has_is_pinned(self) -> None:
        self.archive("glib", self.glib | {"b.c": GPL})
        self.rows.append(f"glib\tb.c\t{sha(GPL.encode())}\tother terms\n")
        self.assertEqual(self.run_it()[0], 0)
        self.archive("glib", self.glib | {"b.c": GPL + "changed\n"})
        self.refused("glib: b.c is not the file that the list has")
        self.rows[-1] = f"glib\t*.c\t{sha(GPL.encode())}\tother terms\n"
        self.refused("a file that the app has needs a row of its own with its SHA-256")

    def test_an_archive_that_is_missing_or_damaged(self) -> None:
        for path, name in (("homebrew-cache/downloads/glib-1.tar.gz", "glib"), ("built-in/xtrans-1.tar.gz", "xtrans"),
                           ("photon-applemedia/third_party/build/cache/gst-plugins-bad-1.tar.gz", "gst-plugins-bad")):
            with self.subTest(name):
                file = self.source / path
                before = file.read_bytes()
                file.unlink()
                self.refused(f"the archive of {name} is not there")
                file.write_bytes(before[:-30])
                self.refused(f"the archive of {name} is not there")  # another SHA-256
                file.write_bytes(before)
        # The lock's sum, and still no archive that can be read.
        broken = self.source / "homebrew-cache/downloads/glib-1.tar.gz"
        broken.write_bytes(broken.read_bytes()[:40])
        self.table["glib"] = sha(broken.read_bytes())
        self.refused("glib-1.tar.gz cannot be read")

    def test_other_downloads_of_a_formula(self) -> None:
        self.archive("resource", {"b.c": GPL})
        del self.table["resource"]
        self.refused("resource-1: b.c has no row in the list")
        self.rows.append("resource-1\tb.c\t-\ta tool\n")
        self.assertEqual(self.run_it()[0], 0)
        patch = self.source / "homebrew-cache/downloads/x.patch"
        patch.write_text("diff --git a/a b/a\n")
        self.assertEqual(self.run_it()[0], 0)
        patch.write_text("+/* GPLv2 */\n")
        self.refused("x.patch, which is no archive, names the GPL")


class CommittedListTest(unittest.TestCase):
    def test_rows(self) -> None:
        lines = [r.split("\t") for r in (ROOT / LIST).read_text(encoding="utf-8").splitlines() if r and r[0] != "#"]
        self.assertEqual({len(r) for r in lines}, {4})
        self.assertEqual(len({(r[0], r[1]) for r in lines}), len(lines))
        for package, path, app, _ in lines:
            self.assertRegex(app, r"^(-|[0-9a-f]{64})$", path)
            # A folder that libintl is built from has no row for all of it.
            self.assertNotIn(path, ("*", "gettext-runtime/*", "gettext-runtime/intl/*", "gettext-runtime/intl/gnulib-lib/*"), package)

    def test_both_workflows_run_the_scan(self) -> None:
        for name in ("alpha-release.yml", "release.yml"):
            text = (ROOT / ".github/workflows" / name).read_text(encoding="utf-8")
            self.assertTrue(re.search(r'gather-own-builds\.sh "\$SRC"\n(.*\n)*? +python3 -B scripts/release/gpl_headers\.py "\$SRC"\n', text), name)


if __name__ == "__main__":
    unittest.main()
