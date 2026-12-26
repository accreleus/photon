#!/usr/bin/env python3
"""Self-test of scripts/release/third-party-notices.sh: what each kind of output must carry.

A stand-in `cargo` answers with a short list of crates, and a stand-in `rustc` with the version it is
asked for. Everything after them is the real script with the repository's own tables. No Rust, no network.
"""
from __future__ import annotations

import json
import os
import subprocess
import tempfile
import unittest
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[2]
SCRIPT = REPO_ROOT / "scripts" / "release" / "third-party-notices.sh"
SEP = "=" * 80
CARGO = """#!/usr/bin/env bash
case "$1 $2" in
    "about --version") ;;
    "about generate") while [[ "$1" != -o ]]; do shift; done; cp "$STAND_IN/crates.txt" "$2" ;;
    "metadata --locked") cat "$STAND_IN/metadata.json" ;;
    *) echo "stand-in cargo: $*" >&2; exit 1 ;;
esac
"""
RUSTC = """#!/usr/bin/env bash
echo "rustc ${1#+} (stand-in)"
"""
# The builds of Photon itself, by the script's options.
OURS = {"native": [], "web": ["--web"], "android": ["--android"]}


class ThirdPartyNoticesTest(unittest.TestCase):
    def setUp(self) -> None:
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.dir = Path(tmp.name)
        for name, text in (("cargo", CARGO), ("rustc", RUSTC)):
            (self.dir / name).write_text(text, encoding="utf-8")
            (self.dir / name).chmod(0o755)
        self.out = self.dir / "out" / "NOTICES.txt"

    def run_script(
        self, *options: str, root: str = "quasar-client-core", quiet: bool = True
    ) -> subprocess.CompletedProcess[str]:
        """Run it for `root` and, with `quiet`, for a crate of that name whose licence text has no holder."""
        sections = (
            f"MIT License (MIT)\n\nUsed by:\n  - {root} 1.2.3\n\nCopyright (c) 2026 Someone\n",
            "MIT License (MIT)\n\nUsed by:\n  - quiet 1.0.0\n\nPermission is hereby granted\n",
        )
        (self.dir / "crates.txt").write_text(
            "MIT License (MIT): 2 crate(s)\n" + "".join(f"\n{SEP}\n{s}" for s in sections[: 1 + quiet]), encoding="utf-8"
        )
        crate = self.dir / "quiet"
        crate.mkdir(exist_ok=True)
        package = {"name": "quiet", "version": "1.0.0", "source": None}
        package["manifest_path"] = str(crate / "Cargo.toml")
        (self.dir / "metadata.json").write_text(json.dumps({"packages": [package]}), encoding="utf-8")
        env = {k: v for k, v in os.environ.items() if k != "PHOTON_RUST_TOOLCHAIN"}
        env |= {"PATH": f"{self.dir}:{env['PATH']}", "STAND_IN": str(self.dir)}
        return subprocess.run(
            ["bash", str(SCRIPT), *options, str(self.out)], env=env, capture_output=True, text=True
        )

    def quiet_file(self, name: str, text: str) -> None:
        (self.dir / "quiet").mkdir()
        (self.dir / "quiet" / name).write_text(text, encoding="utf-8")

    def test_a_holder_in_a_file_that_was_not_taken_stops_every_build(self) -> None:
        self.quiet_file("COPYING", "Copyright (c) 2020 Someone Else\n")
        for build, options in OURS.items():
            with self.subTest(build=build):
                done = self.run_script(*options)
                self.assertEqual(done.returncode, 1, done.stderr)
                self.assertIn("quiet 1.0.0: COPYING names a holder", done.stderr)
                self.assertFalse(self.out.exists(), "no incomplete file is left")

    def test_every_build_carries_the_standard_library(self) -> None:
        for build, options in OURS.items():
            with self.subTest(build=build):
                done = self.run_script(*options, quiet=False)
                self.assertEqual(done.returncode, 0, done.stderr)
                text = self.out.read_text(encoding="utf-8")
                self.assertRegex(text, r"\n  \* rust-std [0-9.]+: the Rust standard library")
                self.assertIn("Copyright (c) The Rust Project Contributors", text)
                self.assertEqual("  * rust-std-wasm32 " in text, build == "web")
                self.out.unlink()

    def test_the_flatpaks_plugin_has_its_own_root_and_standard_library(self) -> None:
        source = self.dir / "source"
        (source / "net" / "rtp").mkdir(parents=True)
        (source / "net" / "rtp" / "Cargo.toml").touch()
        done = self.run_script("--gst-plugin-rtp", str(source), root="gst-plugin-rtp")
        self.assertEqual(done.returncode, 0, done.stderr)
        text = self.out.read_text(encoding="utf-8")
        self.assertIn("The Rust standard library inside the app and the plugin", text)


if __name__ == "__main__":
    unittest.main()
