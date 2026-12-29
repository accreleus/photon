#!/usr/bin/env python3
"""Unit tests for scripts/release/rust_std.py, and for its rows in embedded-notices.tsv."""
from __future__ import annotations

import io
import re
import subprocess
import sys
import tempfile
import unittest
from contextlib import redirect_stderr, redirect_stdout
from pathlib import Path
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parent))
import embedded_notices  # noqa: E402
import rust_std as mod  # noqa: E402

SEP = "=" * 80
OTHER = "b" * 40
CRATES = {"addr2line", "adler2", "cfg-if", "gimli", "hashbrown", "libc", "memchr", "miniz_oxide", "object"}
CRATES |= {"rustc-demangle"}
ROWS = embedded_notices.load_rows(mod.TABLE)
VERSIONS = sorted({r.version for r in ROWS if r.crate == "rust-std"})


def notices(version: str) -> str:
    """A notices file for a build with the standard library of `version`."""
    listed = f"MIT License (MIT)\n\nUsed by:\n  - {embedded_notices.ROOT_CRATE} 1.2.3\n\nCopyright (c) 2026 Someone\n"
    head = f"{mod.named(version, mod.commit_of(version, ROWS))}\n"
    return embedded_notices.apply_rows(f"{head}\n{SEP}\n{listed}", ROWS, frozenset({("rust-std", version)}))


def binary(commit: str, *paths: str) -> bytes:
    return b"\0".join(p.encode() for p in (f"/rustc/{commit}/library/core/src/fmt/mod.rs", *paths)) + b"\0"


class RustStdTest(unittest.TestCase):
    def setUp(self) -> None:
        self.version = VERSIONS[-1]
        self.commit = mod.commit_of(self.version, ROWS)
        self.notices = notices(self.version)

    def problems(self, data: bytes, text: str | None = None) -> str:
        return "\n".join(mod.problems(data, self.notices if text is None else text, ROWS)[0])

    def test_both_forms_of_path_are_read(self) -> None:
        # Rust's own builds have had the first and the second form, Homebrew's has the third.
        for form in ("/cargo/registry/25cdd57fae9f0462/", "/rust/deps/", "/cargo/deps/"):
            with self.subTest(form):
                good = binary(self.commit, f"{form}gimli-0.34.0/src/read/line.rs")
                self.assertEqual(mod.inside(good), {("gimli", "0.34.0")})
                self.assertEqual(self.problems(good), "")
                other = binary(self.commit, f"{form}gimli-0.99.0/src/read/line.rs")
                self.assertIn("has gimli 0.99.0 in its Rust standard library", self.problems(other))

    def test_none_found_fails(self) -> None:
        own = "/home/x/.cargo/registry/src/index.crates.io-1/gimli-0.34.0/src/lib.rs"
        self.assertEqual(mod.inside(binary(self.commit, own)), set())
        self.assertIn("names no crate inside its standard library", self.problems(binary(self.commit, own)))

    def test_a_form_of_path_that_is_not_known_fails_beside_one_that_is(self) -> None:
        known = ("/rust/deps/gimli-0.34.0/src/lib.rs", "/x/registry/src/index.crates.io-1/evil-0.1.0/src/lib.rs")
        self.assertEqual(self.problems(binary(self.commit, *known)), "")
        for path in (
            "/rust/vendor/gimli-0.99.0/src/lib.rs",
            # Below such a root any file counts, and beside a crate's source any root.
            "/rust/vendor/ring-0.99.0/crypto/x.rs",
            "/x/registry/new/index/ring-0.99.0/crypto/x.rs",
            "/rust/new-root/gimli-0.99.0/src/lib.rs",
            "/rust/new-root/gimli-0.99.0/build.rs",
        ):
            with self.subTest(path):
                found = self.problems(binary(self.commit, *known, path))
                self.assertIn(f"in a form that this check does not know: {path}", found)
                self.assertIn("in a folder without a version in its name", found)

    def test_a_source_tree_in_a_folder_with_a_version_is_no_crate(self) -> None:
        std = "/rust/deps/gimli-0.34.0/src/lib.rs"
        for path in (
            "/Users/dev/photon-0.6.10/core/src/lib.rs",
            "/Users/dev/photon-0.6.10/shells/photon/src/main.rs",
            "/private/tmp/x/gstreamer-1.28.10/subprojects/gst-plugins-rs/net/rtp/src/lib.rs",
        ):
            with self.subTest(path):
                self.assertEqual(self.problems(binary(self.commit, std, path)), "")
                # A crate below it is still one.
                below = path.replace("/src/", "/vendor/gimli-0.99.0/src/")
                self.assertIn(below[-40:], self.problems(binary(self.commit, std, below)))

    def test_a_version_line_that_the_record_does_not_have_fails(self) -> None:
        good = binary(self.commit, "/rust/deps/gimli-0.34.0/src/lib.rs")
        line = mod.named(self.version, self.commit)
        for version, message in (
            ("1.999.0", "no notices for the standard library of Rust 1.999.0"),
            # Another version's name on this one's commit.
            (VERSIONS[0], f"Rust {VERSIONS[0]} is commit {mod.commit_of(VERSIONS[0], ROWS)} in the record"),
        ):
            with self.subTest(version):
                text = self.notices.replace(line, mod.named(version, self.commit))
                self.assertIn(message, self.problems(good, text))

    def test_a_compiler_that_cargo_takes_instead_is_found(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            crate, home = root / "repo" / "shells" / "photon", root / "home"
            crate.mkdir(parents=True)
            home.mkdir()

            def found(**env: str) -> str:
                return mod.other_compiler({"CARGO_HOME": str(home), **env}, crate) or ""

            self.assertEqual(found(), "")
            self.assertEqual(found(RUSTC_WRAPPER="sccache", CARGO_BUILD_RUSTC_WRAPPER="sccache"), "")
            for name in ("RUSTC", "CARGO_BUILD_RUSTC"):
                self.assertIn(name, found(**{name: "/other/rustc"}))
            for file in (crate / ".cargo/config.toml", root / "repo/.cargo/config", home / "config.toml"):
                file.parent.mkdir(exist_ok=True)
                for text, other in (
                    ('[build]\nrustc-wrapper = "sccache"\njobs = 4\n[env]\nrustc = "x"\n', False),
                    ('# build.rustc = "x"\n[build]\n# rustc = "x"\n', False),
                    ('[build]\njobs = 4\nrustc = "/other/rustc"\n', True),
                    ('build.rustc = "/other/rustc"\n', True),
                    ('build = { jobs = 4, rustc = "/other/rustc" }\n', True),
                    ('build = { "rustc" = "/other/rustc" }\n', True),
                    ('build = { rustflags = ["--cfg", "rustc=1"] }\n', False),
                    ('[ "build" ] # x\n"rustc"="/other/rustc"\n', True),
                ):
                    with self.subTest(file=file.relative_to(root), text=text):
                        file.write_text(text, encoding="utf-8")
                        self.assertEqual(str(file) in found(), other)
                file.unlink()

    def test_the_notices_are_for_the_compiler_that_built_it(self) -> None:
        std = "/cargo/registry/25cdd57fae9f0462/gimli-0.34.0/src/lib.rs"
        for data, message in (
            (binary(OTHER, std), f"standard library of Rust commit {OTHER}, and the notices are for {self.commit}"),
            (binary(self.commit, std) + binary(OTHER), OTHER),
            (std.encode(), "names no Rust compiler"),
        ):
            with self.subTest(message):
                self.assertIn(message, self.problems(data))
        good = binary(self.commit, std)
        line = mod.named(self.version, self.commit)
        self.assertIn("the notices are for none", self.problems(good, self.notices.replace(line, "")))
        # The other version's file has the same texts, and is still the wrong one.
        for version in VERSIONS[:-1]:
            self.assertIn("the notices are for", self.problems(good, notices(version)))

    def test_a_notice_that_is_missing_or_shortened_fails(self) -> None:
        good = binary(self.commit, "/rust/deps/gimli-0.34.0/src/lib.rs")
        self.assertEqual(self.problems(good), "")
        for row in (r for r in ROWS if (r.crate, r.version) == ("rust-std", self.version)):
            with self.subTest(row.covers):
                self.assertIn(row.covers, self.problems(good, self.notices.replace(row.covers, "")))
                if row.text:
                    last = row.text.strip("\n").splitlines()[-1]
                    self.assertIn(row.covers, self.problems(good, self.notices.replace(last, "")))

    def test_the_command_compares_a_file(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            library, listed = Path(tmp) / "photon", Path(tmp) / "NOTICES.txt"
            listed.write_text(self.notices, encoding="utf-8")
            for commit, code in ((self.commit, 0), (OTHER, 1)):
                library.write_bytes(binary(commit, "/rust/deps/gimli-0.34.0/src/lib.rs"))
                with redirect_stdout(io.StringIO()), redirect_stderr(io.StringIO()):
                    self.assertEqual(mod.main(["check", str(library), str(listed)]), code)

    def test_the_check_of_the_macos_app_looks_at_its_program(self) -> None:
        wrong = "THIRD-PARTY-NOTICES.txt is not for the Rust standard library in the app"
        with tempfile.TemporaryDirectory() as tmp:
            app = Path(tmp) / "Photon.app"
            licences = app / "Contents" / "Resources" / "ThirdPartyLicenses"
            (app / "Contents" / "MacOS").mkdir(parents=True)
            licences.mkdir(parents=True)
            (licences / "THIRD-PARTY-NOTICES.txt").write_text(self.notices, encoding="utf-8")
            for commit, refused in ((self.commit, False), (OTHER, True)):
                (app / "Contents" / "MacOS" / "Photon").write_bytes(binary(commit, "/rust/deps/gimli-0.34.0/"))
                script = mod.REPO_ROOT / "scripts" / "release" / "check-macos-bundle-licences.sh"
                done = subprocess.run(["bash", str(script), str(app)], capture_output=True, text=True)
                # The rest of the app is not there, so it stops after the notices in any case.
                self.assertIn("missing GStreamer SBOM", done.stderr)
                self.assertEqual(wrong in done.stderr, refused, done.stderr)

    def test_a_compiler_without_compared_texts_is_refused(self) -> None:
        def run(release: str, commit: str) -> tuple[int, str, str]:
            text = f"rustc {release} (x 2026-01-01)\nbinary: rustc\ncommit-hash: {commit}\nrelease: {release}\n"
            out, err = io.StringIO(), io.StringIO()
            with mock.patch.object(sys, "stdin", io.StringIO(text)), redirect_stdout(out), redirect_stderr(err):
                return mod.main(["named"]), out.getvalue(), err.getvalue()

        for version in VERSIONS:
            commit = mod.commit_of(version, ROWS)
            code, out, _ = run(version, commit)
            self.assertEqual((code, out), (0, f"Rust standard library: {version} (commit {commit})\n"))
        for release, commit, message in (
            ("1.999.0", OTHER, "no notices for the standard library of Rust 1.999.0"),
            (self.version, OTHER, f"are for commit {self.commit}, and this compiler is from {OTHER}"),
            # A distribution's own build does not say.
            (self.version, "unknown", "this compiler is from unknown"),
            ("", "", "not what rustc -vV prints"),
        ):
            with self.subTest(message):
                code, out, err = run(release, commit)
                self.assertEqual((code, out), (1, ""))
                self.assertIn(message, err)

    def test_the_rust_in_a_binary_is_found_by_its_commit(self) -> None:
        for version in VERSIONS:
            commit = mod.commit_of(version, ROWS)
            self.assertEqual(mod.linked(binary(commit), ROWS), (version, commit))
        for data, message in (
            (b"", "names 0 Rust compilers"),
            (binary(self.commit) + binary(OTHER), "names 2 Rust compilers"),
            (binary(OTHER), f"no notices for the standard library of Rust commit {OTHER}"),
        ):
            with self.subTest(message), self.assertRaisesRegex(ValueError, message):
                mod.linked(data, ROWS)

    def test_every_version_has_the_same_record(self) -> None:
        """The crates and holders inside it, by name: a version cannot have fewer than another."""
        self.assertGreater(len(VERSIONS), 1)
        for version in VERSIONS:
            with self.subTest(version):
                covers = [r.covers for r in ROWS if (r.crate, r.version) == ("rust-std", version)]
                named = {m[1] for m in map(re.compile(r"the crate (\S+) [\d.]+, inside").match, covers) if m}
                self.assertEqual(named, CRATES)
                self.assertTrue(any("The Crossbeam Project Developers" in c for c in covers))
                self.assertEqual(
                    embedded_notices.find_missing(notices(version), frozenset({("rust-std", version)})), []
                )

    def test_there_is_no_second_record(self) -> None:
        root = mod.REPO_ROOT
        files = subprocess.run(
            ["git", "ls-files", "--cached", "--others", "--exclude-standard", "packaging", "docs/licenses"],
            cwd=root, check=True, capture_output=True, text=True,
        ).stdout.splitlines()
        second = [
            f for f in files
            if (root / f).is_file() and re.search(rb"^  \* rust-std[a-z0-9-]* \d", (root / f).read_bytes(), re.M)
        ]
        self.assertEqual(second, [])


if __name__ == "__main__":
    unittest.main()
