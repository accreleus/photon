#!/usr/bin/env python3
"""Self-test of gather_interface_files.py, with a stand-in `cargo` and made-up crates. No network."""
from __future__ import annotations

import json
import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

SCRIPT = Path(__file__).with_name("gather_interface_files.py")
ROOT = SCRIPT.parents[2]
BLUR = "wayland-protocols-plasma-1.2.3/plasma-wayland-protocols/src/protocols/blur.xml"


class GatherInterfaceFilesTest(unittest.TestCase):
    def setUp(self) -> None:
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.dir = Path(tmp.name)
        packages = []
        for name, files in {
            "wayland-protocols-plasma": ("plasma-wayland-protocols/src/protocols/blur.xml", "plasma-wayland-protocols/LICENSES/LGPL.txt", "src/lib.rs"),
            "atspi-common": ("xml/Accessible.xml", "xml/schemas/Types.xml"),
        }.items():
            for file in files:
                path = self.dir / "crates" / name / file
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_text(f"{name} {file}")
            packages.append({"name": name, "version": "1.2.3", "manifest_path": str(self.dir / "crates" / name / "Cargo.toml")})
        self.tell(packages)
        self.packages = packages
        (self.dir / "cargo").write_text('#!/bin/sh\ncat "$(dirname "$0")/metadata.json"\n')
        (self.dir / "cargo").chmod(0o755)
        self.out = self.dir / "archive"
        self.out.mkdir()

    def tell(self, packages: list[dict]) -> None:
        (self.dir / "metadata.json").write_text(json.dumps({"packages": packages}))

    def run_script(self, *options: str) -> subprocess.CompletedProcess[str]:
        env = os.environ | {"PATH": f"{self.dir}:{os.environ['PATH']}"}
        return subprocess.run([sys.executable, "-B", str(SCRIPT), *options, str(self.out)], env=env, capture_output=True, text=True)

    def refused(self, done: subprocess.CompletedProcess[str], words: str) -> None:
        self.assertEqual(done.returncode, 1, done.stdout)
        self.assertIn(words, done.stderr)

    def test_the_folders_are_taken_whole(self) -> None:
        self.assertEqual(self.run_script().returncode, 0)
        there = self.out / "interface-files"
        self.assertEqual(sorted(str(p.relative_to(there)) for p in there.rglob("*") if p.is_file()), [
            "atspi-common-1.2.3/xml/Accessible.xml", "atspi-common-1.2.3/xml/schemas/Types.xml",
            "wayland-protocols-plasma-1.2.3/plasma-wayland-protocols/LICENSES/LGPL.txt", BLUR,
        ])
        self.assertEqual(self.run_script("--check").returncode, 0)

    def test_an_archive_without_a_file_is_refused(self) -> None:
        self.refused(self.run_script("--check"), f"interface-files/{BLUR} is missing")
        self.run_script()
        (self.out / "interface-files" / BLUR).unlink()
        self.refused(self.run_script("--check"), f"interface-files/{BLUR} is missing")

    def test_a_changed_file_is_refused(self) -> None:
        self.run_script()
        (self.out / "interface-files" / BLUR).write_text("another")
        self.refused(self.run_script("--check"), f"interface-files/{BLUR} is not the crate's")

    def test_a_crate_that_is_gone_or_has_moved_its_files_is_refused(self) -> None:
        (self.dir / "crates/atspi-common/xml/Accessible.xml").rename(self.dir / "crates/atspi-common/xml/Other.xml")
        self.refused(self.run_script(), "atspi-common 1.2.3 has no xml/Accessible.xml")
        self.tell(self.packages[:1])
        self.refused(self.run_script(), "atspi-common is not in shells/photon/Cargo.lock")

    def test_the_workflows_gather_and_check(self) -> None:
        workflow = (ROOT / ".github/workflows/alpha-release.yml").read_text(encoding="utf-8")
        gather, check, pack = (workflow.find(words) for words in (
            'gather_interface_files.py "$SRC"', 'gather_interface_files.py --check "$SRC"', "-linux-gstreamer-source\"\n"))
        self.assertTrue(0 < pack < gather < check < workflow.find("tar -C", check), "gathered and checked before it is packed")


if __name__ == "__main__":
    unittest.main()
