#!/usr/bin/env python3
"""Unit tests for scripts/release/mobile_backend_licences.py."""
from __future__ import annotations

import hashlib
import shutil
import sys
import tempfile
import unittest
import zipfile
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import mobile_backend_licences as mod  # noqa: E402

THIRD_PARTY = mod.REPO_ROOT / "third_party"
IN_RECORDS = (mod.APACHE, mod.GPUI_MOBILE, "LICENSE-APACHE-zed")


class MobileBackendLicencesTest(unittest.TestCase):
    def setUp(self) -> None:
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.tmp = Path(tmp.name)

    def app(self, platform: str, content: bytes | None) -> Path:
        """A built app of `platform` that holds `content` as its licence file, or none."""
        if platform == "android":
            app = self.tmp / "app-debug.apk"
            with zipfile.ZipFile(app, "w") as apk:
                apk.writestr("AndroidManifest.xml", "")
                if content is not None:
                    apk.writestr("assets/MOBILE-BACKEND-LICENCES.txt", content)
        else:
            app = self.tmp / platform / "Photon.app"
            app.mkdir(parents=True, exist_ok=True)
            if content is not None:
                (app / "MOBILE-BACKEND-LICENCES.txt").write_bytes(content)
        return app

    def test_vendored_texts_are_the_recorded_ones(self) -> None:
        for crate in ("gpui_ios", "gpui_android", "gpui_ui_kit"):
            record = (THIRD_PARTY / crate / "PHOTON.md").read_text(encoding="utf-8")
            for name in IN_RECORDS:
                sha = mod.SHA256[name]
                file = THIRD_PARTY / crate / name
                if name == "LICENSE-APACHE-zed" and crate != "gpui_ios":
                    self.assertFalse(file.exists())
                    continue
                self.assertEqual(hashlib.sha256(file.read_bytes()).hexdigest(), sha, file)
                self.assertIn(sha, record)

    def test_each_platform_has_its_texts(self) -> None:
        for platform in mod.PLATFORMS:
            text = mod.document(platform).decode()
            self.assertIn("Copyright 2025-2025 Pierre F. Aubert", text)
            self.assertIn("END OF TERMS AND CONDITIONS", text)
            self.assertIn("Copyright (c) 2026 Jakub Antalik", text)
            self.assertEqual("Copyright 2022 - 2025 Zed Industries, Inc." in text, platform != "android")

    def test_a_complete_build_passes(self) -> None:
        for platform in mod.PLATFORMS:
            out = mod.write(platform, self.tmp / "written")
            mod.check(platform, self.app(platform, out.read_bytes()))

    def test_a_build_without_the_file_fails(self) -> None:
        for platform in mod.PLATFORMS:
            with self.assertRaisesRegex(mod.Missing, "has no"):
                mod.check(platform, self.app(platform, None))
            self.assertEqual(mod.main(["check", platform, str(self.app(platform, None))]), 1)

    def test_a_build_with_another_text_fails(self) -> None:
        for platform in mod.PLATFORMS:
            with self.assertRaisesRegex(mod.Missing, "is not the text"):
                mod.check(platform, self.app(platform, mod.document(platform)[:-100]))

    def test_a_missing_or_empty_source_text_fails(self) -> None:
        for path in mod.APPLE_TEXTS + mod.KIT_TEXTS:
            target = self.tmp / "root" / path
            target.parent.mkdir(parents=True, exist_ok=True)
            shutil.copy(mod.REPO_ROOT / path, target)
        root = self.tmp / "root"
        self.assertEqual(mod.document("ios", root), mod.document("ios"))
        apache = root / "third_party/gpui_ios/LICENSE-APACHE"
        apache.write_text("\n")
        with self.assertRaisesRegex(mod.Missing, "gpui_ios/LICENSE-APACHE"):
            mod.document("ios", root)
        apache.unlink()
        with self.assertRaisesRegex(mod.Missing, "gpui_ios/LICENSE-APACHE"):
            mod.document("ios", root)

    def test_a_changed_source_text_fails(self) -> None:
        root = self.tmp / "root"
        texts = mod.APPLE_TEXTS + mod.ANDROID_TEXTS + mod.KIT_TEXTS
        for path in texts:
            (root / path).parent.mkdir(parents=True, exist_ok=True)
            shutil.copy(mod.REPO_ROOT / path, root / path)
        for platform, (_, backend, _) in mod.PLATFORMS.items():
            for path in backend + mod.KIT_TEXTS:
                original = (root / path).read_bytes()
                (root / path).write_bytes(original.replace(b"a", b"e", 1))
                with self.subTest(platform=platform, path=path):
                    with self.assertRaisesRegex(mod.Missing, "is not the recorded text"):
                        mod.write(platform, self.tmp / "out", root)
                (root / path).write_bytes(original)
            self.assertEqual(mod.document(platform, root), mod.document(platform))

    def test_unknown_arguments_are_refused(self) -> None:
        self.assertEqual(mod.main(["check", "macos", "x"]), 2)
        self.assertEqual(mod.main([]), 2)


if __name__ == "__main__":
    unittest.main()
