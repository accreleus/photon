#!/usr/bin/env python3
"""The notices of the system files in a program for Linux are whole, and only the Flatpak gets them."""
from __future__ import annotations

import hashlib
import re
import subprocess
import tomllib
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
NOTICES = ROOT / "packaging/flatpak/LINUX-SYSTEM-NOTICES.txt"
TEXTS = {
    "GCC, COPYING.RUNTIME": "9d6b43ce4d8de0c878bf16b54d8e7a10d9bd42b75178153e3af6a815bdc90f74",
    "GCC, COPYING3": "8ceb4b9ee5adedde47b31e975c1d90c73ad27b6b165a1dcd80c7c545eb65b903",
    "Linux, LICENSES/exceptions/Linux-syscall-note": "8e378ab93586eb55135d3bc119cce787f7324f48394777d00c34fa3d0be3303f",
}


class LinuxSystemNoticesTest(unittest.TestCase):
    def setUp(self) -> None:
        parts = NOTICES.read_text(encoding="utf-8").split("\n" + "=" * 80 + "\n")
        self.parts = {title: text for title, _, text in (p.partition("\n\n") for p in parts)}

    def test_the_texts_are_the_projects_own(self) -> None:
        for title, sha in TEXTS.items():
            self.assertEqual(hashlib.sha256(self.parts[title].encode()).hexdigest(), sha, title)

    def test_the_headers(self) -> None:
        gcc = self.parts["GCC, libgcc/crtstuff.c"]
        for words in ("Copyright (C) 1991-2026 Free Software Foundation, Inc.", "Under Section 7 of GPL version 3, you are granted additional"):
            self.assertIn(words, gcc)
        for title in ("The GNU C Library, sysdeps/x86_64/start.S", "The GNU C Library, sysdeps/x86_64/crti.S and crtn.S", "The GNU C Library, csu/abi-note.c"):
            self.assertIn("permission to link the compiled version of this file with other", self.parts[title])
        init = self.parts["The GNU C Library, csu/init.c"]
        self.assertIn("Copyright (C) 1997-2026 Free Software Foundation, Inc.", init)
        self.assertNotIn("permission to link", init)

        others = self.parts["Linux, holders in other headers of include/uapi/linux"]
        self.assertEqual(len(re.findall(r"^linux/\w+\.h:$", others, re.M)), 9)
        self.assertEqual(len(re.findall(r"^(?:Copyright ?)?\([Cc]\)", others, re.M)), 14)
        self.assertIn("Copyright (c) 2010, 2015 Mathieu Desnoyers", self.parts["Linux, include/uapi/linux/membarrier.h"])
        self.assertIn("Copyright (C) 2018-2025 Intel Corporation", self.parts["Linux, include/uapi/linux/nl80211.h"])

    def test_the_crate_with_the_kernel_headers(self) -> None:
        lock = tomllib.loads((ROOT / "Cargo.lock").read_text(encoding="utf-8"))
        versions = [p["version"] for p in lock["package"] if p["name"] == "linux-raw-sys"]
        self.assertEqual(versions, re.findall(r"linux-raw-sys (\d\S+)", NOTICES.read_text(encoding="utf-8")))

    def test_the_flatpak_gets_them(self) -> None:
        script = (ROOT / "packaging/flatpak/photon-flatpak.sh").read_text(encoding="utf-8")
        body = re.search(r"^notices\(\) \{\n(.*?)^\}", script, re.M | re.S)[1]
        self.assertIn('cp "$HERE/LINUX-SYSTEM-NOTICES.txt" "$out/"', body)
        workflow = (ROOT / ".github/workflows/alpha-release.yml").read_text(encoding="utf-8")
        self.assertRegex(workflow, r"for f in LICENSE [^;]*\bLINUX-SYSTEM-NOTICES\.txt\b[^;]*; do")

    def test_nothing_else_has_them(self) -> None:
        for words in ("GCC RUNTIME LIBRARY EXCEPTION", "SPDX-Exception-Identifier: Linux-syscall-note"):
            found = subprocess.run(["grep", "-rlF", "--exclude-dir=generated", words, "packaging", "docs"], cwd=ROOT, stdout=subprocess.PIPE, text=True).stdout
            self.assertEqual(found.split(), ["packaging/flatpak/LINUX-SYSTEM-NOTICES.txt"])


if __name__ == "__main__":
    unittest.main()
