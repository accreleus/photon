#!/usr/bin/env python3
"""Self-test of scripts/release/third-party-notices.sh: what each kind of output must carry.

A stand-in `cargo` answers with a short list of crates, a stand-in `rustc` with the version it is asked
for, and a stand-in `flatpak` with that of the SDK's `rustc`. Everything after them is the real script with
the repository's own tables. No Rust, no Flatpak, no network.
"""
from __future__ import annotations

import json
import os
import re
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
    "about generate") touch "$STAND_IN/generated"; while [[ "$1" != -o ]]; do shift; done; cp "$STAND_IN/crates.txt" "$2" ;;
    "metadata --locked") cat "$STAND_IN/metadata.json" ;;
    *) echo "stand-in cargo: $*" >&2; exit 1 ;;
esac
"""
# As `rustc -vV` prints it, with the commit of the version unless the test sets another.
VERBOSE = """
case "$version" in
    1.100.0) commit=0ef1bc386059596dada8fb65b50425aab2ea637a ;;
    1.100.1) commit=20ddd01716a87c0fcf06ae4752d85a4abc15bcdf ;;
    *) commit=ffffffffffffffffffffffffffffffffffffffff ;;
esac
printf 'rustc %s (stand-in)\\nbinary: rustc\\ncommit-hash: %s\\nrelease: %s\\n' \\
    "$version" "${STAND_IN_COMMIT:-$commit}" "$version"
"""
RUSTC = """#!/usr/bin/env bash
version="${1#+}"
[[ "$2" == -vV ]] || { echo "rustc $version (stand-in)"; exit; }
""" + VERBOSE
FLATPAK = """#!/usr/bin/env bash
if [[ "$*" != "run --user --command=/usr/lib/sdk/rust-stable/bin/rustc org.freedesktop.Sdk//26.08 -vV" ]]; then
    echo "stand-in flatpak: $*" >&2; exit 1
fi
version="$SDK_RUST"
""" + VERBOSE
# The builds of Photon itself, by the script's options.
OURS = {"native": [], "web": ["--web"], "android": ["--android"], "flatpak": ["--flatpak"]}
PINNED = "1.100.0"
STD_RE = re.compile(r"^Rust standard library: (\S+) \(commit ([0-9a-f]{40})\)$", re.M)


class ThirdPartyNoticesTest(unittest.TestCase):
    def setUp(self) -> None:
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.dir = Path(tmp.name)
        for name, text in (("cargo", CARGO), ("rustc", RUSTC), ("flatpak", FLATPAK)):
            (self.dir / name).write_text(text, encoding="utf-8")
            (self.dir / name).chmod(0o755)
        self.out = self.dir / "out" / "NOTICES.txt"

    def run_script(
        self, *options: str, root: str = "quasar-client-core", quiet: bool = True, **more: str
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
        env = {k: v for k, v in os.environ.items() if k not in ("PHOTON_RUST_TOOLCHAIN", "RUSTC", "CARGO_BUILD_RUSTC")}
        env["CARGO_HOME"] = str(self.dir / "cargo-home")
        env |= {"PATH": f"{self.dir}:{env['PATH']}", "STAND_IN": str(self.dir), "SDK_RUST": "1.100.1"}
        env |= more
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

    def plugin(self) -> list[str]:
        source = self.dir / "source"
        (source / "net" / "rtp").mkdir(parents=True, exist_ok=True)
        (source / "net" / "rtp" / "Cargo.toml").touch()
        return ["--gst-plugin-rtp", str(source)]

    def every_output(self) -> dict[str, tuple[list[str], str]]:
        """Each output's options and the crate that its list is made for."""
        ours = {build: (options, "quasar-client-core") for build, options in OURS.items()}
        return ours | {"plugin": (self.plugin(), "gst-plugin-rtp")}

    def test_every_output_names_the_standard_library_that_is_in_it(self) -> None:
        """The pinned toolchain's, and in the Flatpak that of the SDK, for the app and the plugin."""
        records = {}
        for build, (options, root) in self.every_output().items():
            with self.subTest(build=build):
                done = self.run_script(*options, root=root, quiet=False)
                self.assertEqual(done.returncode, 0, done.stderr)
                text = self.out.read_text(encoding="utf-8")
                version = "1.100.1" if build in ("flatpak", "plugin") else PINNED
                self.assertEqual([v for v, _ in STD_RE.findall(text)], [version])
                self.assertEqual(set(re.findall(r"^  \* rust-std (\S+?):? ", text, re.M)), {version})
                self.assertIn("Copyright (c) The Rust Project Contributors", text)
                self.assertEqual("  * rust-std-wasm32 " in text, build == "web")
                records[build] = re.findall(r"^  \* rust-std \S+ (.*)$", text, re.M)
                self.out.unlink()
        # One record: the same crates and holders everywhere.
        self.assertEqual(len(records), 5)
        for build, record in records.items():
            self.assertEqual(record, records["native"], build)
            for name in ("addr2line", "gimli", "object", "The Crossbeam Project Developers"):
                self.assertIn(name, "\n".join(record), build)

    def test_a_flatpak_whose_rust_has_no_compared_texts_stops(self) -> None:
        for build in ("flatpak", "plugin"):
            options, root = self.every_output()[build]
            for sdk, message in (
                ({"SDK_RUST": "1.100.2"}, "no notices for the standard library of Rust 1.100.2"),
                ({"STAND_IN_COMMIT": "a" * 40}, f"this compiler is from {'a' * 40}"),
                ({"SDK_RUST": ""}, "not what rustc -vV prints"),
            ):
                with self.subTest(build=build, sdk=sdk):
                    done = self.run_script(*options, root=root, quiet=False, **sdk)
                    self.assertNotEqual(done.returncode, 0)
                    self.assertIn(message, done.stderr)
                    self.assertFalse(self.out.exists())

    def test_a_flatpak_does_not_fall_back_to_the_pinned_rust(self) -> None:
        (self.dir / "flatpak").write_text("#!/usr/bin/env bash\necho no SDK >&2; exit 1\n", encoding="utf-8")
        for build in ("flatpak", "plugin"):
            options, root = self.every_output()[build]
            with self.subTest(build=build):
                done = self.run_script(*options, root=root, quiet=False, PHOTON_RUST_TOOLCHAIN=PINNED)
                self.assertNotEqual(done.returncode, 0)
                self.assertIn("no SDK", done.stderr)
                self.assertFalse(self.out.exists())

    def test_another_toolchain_of_the_macos_build_is_not_taken_for_the_pinned_one(self) -> None:
        done = self.run_script(quiet=False, PHOTON_RUST_TOOLCHAIN="1.99.1")
        self.assertNotEqual(done.returncode, 0)
        self.assertIn("no notices for the standard library of Rust 1.99.1", done.stderr)

    def test_a_compiler_that_cargo_takes_instead_of_the_toolchains_stops(self) -> None:
        (self.dir / "cargo-home").mkdir()
        config = self.dir / "cargo-home" / "config.toml"
        for build, options in OURS.items():
            for name in ("RUSTC", "CARGO_BUILD_RUSTC", "config", "RUSTC_WRAPPER"):
                with self.subTest(build=build, name=name):
                    config.write_text('[build]\nrustc = "/other/rustc"\n' if name == "config" else "", encoding="utf-8")
                    env = {} if name == "config" else {name: "/other/rustc"}
                    done = self.run_script(*options, quiet=False, **env)
                    # The Flatpak is built in a sandbox, where none of these are.
                    if build == "flatpak" or name == "RUSTC_WRAPPER":
                        self.assertEqual(done.returncode, 0, done.stderr)
                        self.out.unlink()
                        continue
                    self.assertNotEqual(done.returncode, 0)
                    self.assertIn("cargo takes that compiler", done.stderr)
                    self.assertFalse(self.out.exists())

    def test_the_browser_build_stops_before_cargo_about_without_its_own_rows(self) -> None:
        # 1.100.1 has the rows that every output needs, and none for wasm32.
        done = self.run_script("--web", quiet=False, PHOTON_RUST_TOOLCHAIN="1.100.1")
        self.assertNotEqual(done.returncode, 0)
        self.assertIn("rust-std-wasm32", done.stderr)
        self.assertFalse((self.dir / "generated").exists())

    def test_the_workflows_gather_the_flatpaks_notices_with_a_session_bus(self) -> None:
        """The step runs a program of the SDK, and a runner has no session bus of its own."""
        found = {}
        for file in sorted((REPO_ROOT / ".github" / "workflows").glob("*.yml")):
            for line in file.read_text(encoding="utf-8").splitlines():
                if re.search(r"^[^#]*photon-flatpak\.sh notices", line):
                    found.setdefault(file.name, []).append(line.strip().removeprefix("run: "))
        self.assertEqual(set(found), {"alpha-release.yml", "photon-portable.yml"})
        for name, lines in found.items():
            for line in lines:
                self.assertTrue(line.startswith("dbus-run-session -- "), f"{name}: {line}")

    def test_the_flatpak_script_asks_for_the_flatpaks_notices(self) -> None:
        text = (REPO_ROOT / "packaging" / "flatpak" / "photon-flatpak.sh").read_text(encoding="utf-8")
        asked = re.findall(r"third-party-notices\.sh\" (\S+)", text)
        self.assertEqual(sorted(asked), ["--flatpak", "--gst-plugin-rtp"])


if __name__ == "__main__":
    unittest.main()
