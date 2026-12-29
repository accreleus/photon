#!/usr/bin/env python3
"""Tests for scripts/release/plugin_licences.py with small plugins that this test compiles. Needs a C compiler."""
from __future__ import annotations

import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

SCRIPT = Path(__file__).resolve().parent / "plugin_licences.py"
SOURCE = """
struct desc { int major, minor; const char *name, *description; int (*init)(void *); const char *version, *license, *source; };
static const struct desc d = { %d, 28, "%s", "x", 0, "1.28.10", %s, "gst-plugins-ugly" };
const struct desc *gst_plugin_%s_get_desc(void) { return &d; }
"""


class PluginLicencesTest(unittest.TestCase):
    def setUp(self) -> None:
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.app = Path(folder.name) / "Photon.app"
        self.plugins = self.app / "Contents/PlugIns/gstreamer"
        self.plugins.mkdir(parents=True)

    def plugin(self, file: str, licence: str | None, name: str = "", major: int = 1) -> None:
        name = name or file
        source = self.app / f"{file}.c"
        source.write_text(SOURCE % (major, name, f'"{licence}"' if licence is not None else "0", file))
        subprocess.run(["cc", "-shared", "-fPIC", "-o", self.plugins / f"libgst{file}.dylib", source], check=True)

    def run_it(self) -> tuple[int, str]:
        ran = subprocess.run([sys.executable, "-B", SCRIPT, self.app], text=True, stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
        return ran.returncode, ran.stdout

    def test_allowed(self) -> None:
        for file, licence in (("app", "LGPL"), ("rtp", "LGPL"), ("dtls", "BSD"), ("rsrtp", "MPL-2.0"), ("other", "MIT/X11")):
            self.plugin(file, licence)
        self.assertEqual(self.run_it(), (0, "==> 5 plugins, by the licence that each gives: 1 BSD, 2 LGPL, 1 MIT/X11, 1 MPL-2.0\n"))

    def test_refused(self) -> None:
        self.plugin("app", "LGPL")
        for licence in ("GPL", "GPL/QPL", "GPL-3.0-or-later", "AGPL", "LGPL/GPL", "Proprietary", "unknown", "", None):
            with self.subTest(licence):
                self.plugin("cdio", licence)
                status, text = self.run_it()
                self.assertEqual(status, 1)
                self.assertIn(f"libgstcdio.dylib (gst-plugins-ugly) gives its licence as {licence or 'nothing'!r}", text)
                self.assertNotIn("libgstapp", text)

    def test_what_cannot_be_read(self) -> None:
        self.assertEqual(self.run_it(), (1, "ERROR: plugin licences: the app has no plugins\n"))
        self.plugin("app", "LGPL")
        (self.plugins / "libgstbroken.dylib").write_bytes(b"not a library")
        status, text = self.run_it()
        self.assertEqual((status, "libgstbroken.dylib has no description that can be read" in text), (1, True), text)
        (self.plugins / "libgstbroken.dylib").rename(self.plugins / "libgstx264.dylib")
        (self.plugins / "libgstx264.dylib").write_bytes((self.plugins / "libgstapp.dylib").read_bytes())
        self.assertEqual(self.run_it()[0], 1)  # a plugin under another file name

    def test_a_description_of_something_else(self) -> None:
        for more in ({"name": "other"}, {"major": 2}):
            self.plugin("app", "LGPL", **more)
            status, text = self.run_it()
            self.assertEqual((status, "has a description of another plugin or version" in text), (1, True), text)


if __name__ == "__main__":
    unittest.main()
