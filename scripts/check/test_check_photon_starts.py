#!/usr/bin/env python3
"""Self-test of check-photon-starts.py: what each rule finds and leaves, and that a new place fails."""
import importlib.util
import os
import platform
import pty
import subprocess
import tempfile
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location("starts", HERE / "check-photon-starts.py")
starts = importlib.util.module_from_spec(spec)
spec.loader.exec_module(starts)


def rules(text, path="scripts/a.sh"):
    return [rule for rule, _, _ in starts.places(path, text)]


class Places(unittest.TestCase):
    def test_a_start_is_found(self):
        for text in (
            '"$APP/Contents/MacOS/Photon" --automation s',
            'bin="$bundle/Contents/MacOS"',
            '"$bundle/Contents/MacOS/$name" --version',
            "./target/debug/photon",
            '"$SHELL_DIR/target/$PROFILE/photon" --version',
            "shells/photon/target/dev-app/photon --launch x",
            "target/aarch64-apple-darwin/release/photon",
            "bash scripts/build/photon-macos-app.sh --features automation --run",
            'bash "$ROOT/scripts/build/photon-macos-app.sh" \\\n    --run -- --server x',
            "args+=(--run)",
            "bash packaging/flatpak/photon-flatpak.sh run",
            "flatpak run com.accreleus.Photon",
            'flatpak run --user "$APP_ID" "$@"',
            "open -n build/photon-macos-dev/Photon.app",
            "open -b com.quasar.photon.gpui.dev",
            "cargo run --locked",
            "cargo +1.100.0 run --bin photon -- --server x",
            "cargo_photon run --locked --features automation",
            '    exec "$EXECUTABLE" ${ARGS[@]+x}',
            '"${EXECUTABLE}" --probe-media-runtime',
        ):
            self.assertIn("start", rules(text), text)
        for text in (
            'Command::new(env!("CARGO_BIN_EXE_photon"))',
            '.arg("--automation")',
            '.arg("scripts/build/photon-macos-app.sh")\n    .args(["--features", "automation", "--run"])',
            '.arg("scripts/build/photon-macos-app.sh")\n    .arg("--run")',
            'app.join("Contents").join("MacOS").join(name)',
        ):
            self.assertEqual(rules(text, "tests/a.rs"), ["start"], text)

        listed = 'run(["bash", "scripts/build/photon-macos-app.sh", "--release", "--run"])'
        self.assertEqual(rules(listed, "a.py"), ["start"])

    def test_what_starts_no_app_is_left(self):
        for text in (
            "target/debug/photon-snapshots --list",
            "target/debug/photon-e2e run plan.json",
            "scripts/build/photon-macos-app.sh --release",
            "packaging/flatpak/photon-flatpak.sh build",
            "args+=(--run-id 7)",
            "scripts/build/photon-macos-app.sh; other --run",
            'flatpak run --user --command=sh "$APP_ID" -c true',
            "flatpak run org.flatpak.Builder",
            "cargo run --locked -p fake-quasar",
            "cargo run --bin photon-snapshots",
            "cargo test --locked\nrun something",
            "- run: cargo build",
            "cargo install cargo-about\nrun: x",
            "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
            "# ./target/debug/photon",
            'cp "$BUILT" "$EXECUTABLE"',
        ):
            self.assertEqual(rules(text), [], text)
        self.assertEqual(rules('env!("CARGO_BIN_EXE_photon-e2e")', "tests/a.rs"), [])
        self.assertEqual(rules("//! ./target/debug/photon", "src/a.rs"), [])

    def test_an_install_and_an_installed_copy_are_found(self):
        for text in (
            "scripts/build/photon-build.sh macos --install",
            'bash "$ROOT/scripts/build/photon-build.sh" macos --release --install',
            "scripts/build/photon-macos-app.sh --install",
            'ditto x "$HOME/Applications/Photon.app"',
            "args+=(--install)",
            "open -a Photon",
            "open -g photon://launch/x",
        ):
            self.assertEqual(rules(text), ["installed"], text)
        for text in (
            'home.join("Applications").join("Photon.app")',
            'Command::new("open").args(["-a", "Photon"])',
            'Command::new("bash")\n    .arg("scripts/build/photon-build.sh")\n    .arg("macos")\n'
            '    .arg("--install")',
        ):
            self.assertEqual(rules(text, "a.rs"), ["installed"], text)
        listed = 'run([\n    "scripts/build/photon-build.sh",\n    "macos",\n    "--install",\n])'
        self.assertEqual(rules(listed, "a.py"), ["installed"])
        folded = "run: >\n  scripts/build/photon-build.sh macos\n  --install"
        self.assertEqual(rules(folded, "a.yml"), ["installed"])
        for text in ("scripts/build/photon-build.sh linux --install", "/Applications/Xcode.app"):
            self.assertEqual(rules(text), [], text)
        self.assertEqual(
            sorted(rules("open ~/Applications/Photon.app")), ["installed", "start"]
        )

    def test_a_persons_own_data_is_found(self):
        for path, text in (
            ("a.sh", "PHOTON_DATA=mine ./x"),
            ("a.sh", 'export PHOTON_DATA="mine"'),
            ("a.sh", 'PHOTON_DATA="${PHOTON_DATA:-mine}" ./x'),
            ("a.yml", "        PHOTON_DATA: mine"),
            ("a.yml", "        PHOTON_DATA: 'mine'"),
            ("a.py", 'env["PHOTON_DATA"] = "mine"'),
            ("a.py", 'env = {"PHOTON_DATA": "mine"}'),
            ("a.rs", '.env("PHOTON_DATA", "mine")'),
            ("a.rs", '.env(\n        "PHOTON_DATA",\n        "mine",\n    )'),
            ("a.sh", 'PlistBuddy -c "Add :LSEnvironment:PHOTON_DATA string mine" x'),
            ("a.plist", "<key>PHOTON_DATA</key>\n<string>mine</string>"),
        ):
            self.assertEqual(rules(text, path), ["mine"], text)
        for text in ('PHOTON_DATA="$home" ./x', "PHOTON_DATA=/tmp/mine ./x", "PHOTON_DATA=minefield"):
            self.assertEqual(rules(text), [], text)

    def test_the_line_is_named_across_joined_lines_and_comments(self):
        text = "# one\na \\\n  b\n\nPHOTON_DATA=mine x\n"
        self.assertEqual(starts.places("a.sh", text), [("mine", 5, "PHOTON_DATA=mine x")])


class RunNeedsAPerson(unittest.TestCase):
    """`photon-macos-app.sh --run` without a terminal. Nothing is built or started: the `cargo` that it
    would call next is one that only ends."""

    def said(self, arguments, data=None, terminal=False):
        with tempfile.TemporaryDirectory() as folder:
            cargo = Path(folder, "cargo")
            cargo.write_text("#!/bin/sh\nexit 9\n")
            cargo.chmod(0o755)
            env = {"PATH": f"{folder}:/usr/bin:/bin", "HOME": folder, "BUILD_DIR": f"{folder}/build"}
            if data:
                env["PHOTON_DATA"] = data
            ours, theirs = pty.openpty() if terminal else os.pipe()
            try:
                ends = {"stdin": theirs, "stdout": theirs} if terminal else {
                    "stdin": subprocess.DEVNULL, "stdout": subprocess.DEVNULL
                }
                script = HERE.parent / "build" / "photon-macos-app.sh"
                ran = subprocess.run(
                    ["bash", str(script), *arguments], env=env, stderr=subprocess.PIPE, text=True,
                    timeout=60, **ends,
                )
            finally:
                os.close(ours)
                os.close(theirs)
        return ran.returncode, ran.stderr

    def refused(self, *arguments, **more):
        code, said = self.said(arguments, **more)
        self.assertEqual(code, 2, said)
        self.assertIn("it needs a terminal", said)

    def goes_on(self, *arguments, **more):
        code, said = self.said(arguments, **more)
        # On Apple Silicon to the stand-in for `cargo`; elsewhere the script builds nothing.
        here = (platform.system(), platform.machine()) == ("Darwin", "arm64")
        self.assertEqual(code, 9 if here else 1, said)
        self.assertNotIn("it needs a terminal", said)

    def test_without_a_terminal_it_is_refused(self):
        self.refused("--run")
        self.refused("--run", data="mine")
        self.refused("--release", "--run")
        # A release build does not look at the folder.
        self.refused("--release", "--run", data="/tmp/x")

    def test_a_person_a_folder_and_a_build_go_on(self):
        self.goes_on("--run", terminal=True)
        self.goes_on("--run", data="/tmp/x")
        self.goes_on()


class Known(unittest.TestCase):
    files = {"a.sh": "./target/debug/photon\n", "b.sh": "true\n"}

    def test_a_known_place_passes(self):
        complaints, seen = starts.check(self.files, {("a.sh", "start"): (1, "why")})
        self.assertEqual((complaints, seen), ([], ["a.sh:1: start: why"]))

    def test_a_new_place_a_second_one_and_a_stale_entry_fail(self):
        self.assertIn("1 places, 0 known", starts.check(self.files, {})[0][0])
        twice = {"a.sh": self.files["a.sh"] * 2}
        known = {("a.sh", "start"): (1, "why")}
        self.assertIn("2 places, 1 known", starts.check(twice, known)[0][0])
        self.assertIn("no place left", starts.check({"a.sh": ""}, known)[0][0])
        # Another rule in the same file is no part of the entry.
        mine = {"a.sh": "PHOTON_DATA=mine target/debug/photon\n"}
        self.assertIn("a.sh: mine", starts.check(mine, known)[0][0])

    def test_no_test_and_no_job_is_known_to_use_a_persons_data(self):
        allowed = {
            "scripts/build/photon-macos-app.sh",  # --run and --install
            "shells/photon/src/platform/whose_data.rs",  # what a refusal says
            "shells/photon/tests/whose_data.rs",  # the same text, compared
        }
        self.assertEqual({file for file, rule in starts.KNOWN if rule == "mine"}, allowed)


if __name__ == "__main__":
    unittest.main()
