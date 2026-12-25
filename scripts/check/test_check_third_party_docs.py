#!/usr/bin/env python3
"""Tests for scripts/check/check-third-party-docs.py, run as a command on throwaway repositories."""
from __future__ import annotations

import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

SCRIPT = Path(__file__).resolve().with_name("check-third-party-docs.py")
# The caller's CI variables and git environment must not reach the throwaway repositories.
ENV = {
    key: value
    for key, value in os.environ.items()
    if not key.startswith(("GIT_", "GITHUB_")) and key not in ("CI", "THIRD_PARTY_BASE")
}
ENV.update(GIT_CONFIG_GLOBAL=os.devnull, GIT_CONFIG_NOSYSTEM="1")


class CheckThirdPartyDocsTest(unittest.TestCase):
    def setUp(self) -> None:
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.tmp = Path(tmp.name)
        self.repo = self.tmp / "repo"
        self.repo.mkdir()
        self.git("init", "-q", "-b", "work")
        self.git("config", "user.name", "Test User")
        self.git("config", "user.email", "test@example.invalid")
        self.add_crate("alpha")
        self.base = self.commit()
        self.branch("origin/develop")

    def git(self, *args: str) -> str:
        res = subprocess.run(
            ["git", "-C", str(self.repo), *args], capture_output=True, text=True, check=True, env=ENV
        )
        return res.stdout.strip()

    def branch(self, name: str, commit: str = "HEAD") -> None:
        self.git("update-ref", f"refs/remotes/{name}", commit)

    def commit(self) -> str:
        self.git("add", "-A")
        self.git("commit", "-q", "--allow-empty", "-m", "change")
        return self.git("rev-parse", "HEAD")

    def write(self, path: str, text: str) -> None:
        file = self.repo / "third_party" / path
        file.parent.mkdir(parents=True, exist_ok=True)
        file.write_text(text, encoding="utf-8")

    def add_crate(self, name: str) -> None:
        self.write(f"{name}/Cargo.toml", f'[package]\nname = "{name}"\n')
        self.write(f"{name}/src/lib.rs", f"// {name}: lib\npub mod window;\n")
        self.write(f"{name}/src/window.rs", f"// {name}: window\npub fn open() {{}}\n")
        self.write(f"{name}/PHOTON.md", f"# {name}\n\nInitial provenance.\n")
        self.write(f"{name}/LICENSE-APACHE", "Apache-2.0 text\n")

    def check(self, code: int, *args: str, expect: str = "", **env: str) -> str:
        res = subprocess.run(
            [sys.executable, "-B", str(SCRIPT), "--repo", str(self.repo), *args],
            capture_output=True,
            text=True,
            env={**ENV, **env},
        )
        out = res.stdout + res.stderr
        self.assertEqual(res.returncode, code, out)
        self.assertIn(expect, out)
        return out

    # The hole (#63).

    def test_change_to_a_crate_that_is_new_on_the_integration_branch_fails(self) -> None:
        # gpui_android on integration/0.6.9: its PHOTON.md differs from develop already, so the
        # comparison with develop let every later change to the crate through.
        self.add_crate("gpui_android")
        self.commit()
        self.branch("origin/integration/0.6.9")
        self.write("gpui_android/src/extra.rs", "pub fn extra() {}\n")
        self.commit()
        self.check(1, expect="third_party/gpui_android: changed without updating")

    # The record.

    def test_named_change_passes(self) -> None:
        self.write("alpha/src/window.rs", "// changed\n")
        self.write("alpha/PHOTON.md", "# alpha\n\n1. `src/window.rs`: opens once.\n")
        self.commit()
        self.check(0, expect="third-party records ok: 1 crate(s), 1 changed file(s)")

    def test_change_without_a_record_edit_fails_even_when_already_named(self) -> None:
        self.write("alpha/PHOTON.md", "# alpha\n\n1. `src/window.rs`: opens once.\n")
        self.commit()
        self.branch("origin/develop")
        self.write("alpha/src/window.rs", "// changed\n")
        self.commit()
        out = self.check(1, expect="third_party/alpha: changed without updating")
        self.assertNotIn("does not name", out)

    def test_change_with_an_unrelated_record_edit_fails(self) -> None:
        self.write("alpha/src/window.rs", "// changed\n")
        self.write("alpha/PHOTON.md", "# alpha\n\nReworded. See crates/alpha/src/window.rs upstream.\n")
        self.commit()
        self.check(1, expect="does not name 1 changed file(s): src/window.rs.")

    def test_only_the_unnamed_files_are_reported(self) -> None:
        self.add_crate("beta")
        self.commit()
        self.branch("origin/develop")
        for path in ("alpha/src/lib.rs", "alpha/src/window.rs", "beta/src/lib.rs"):
            self.write(path, "// changed\n")
        self.write("alpha/PHOTON.md", "# alpha\n\n`src/lib.rs`\n")
        self.write("beta/PHOTON.md", "# beta\n\n`src/lib.rs`\n")
        self.commit()
        out = self.check(1, expect="third_party/alpha/PHOTON.md does not name 1 changed file(s): src/window.rs.")
        self.assertNotIn("third_party/beta", out)

    def test_ways_to_name_a_file(self) -> None:
        self.write("alpha/src/window.rs", "// changed\n")
        self.write("alpha/src/web/window.rs", "// new\n")
        both = "does not name 2 changed file(s)"
        for record, code, expect in (
            ("`src/window.rs`, `src/web/window.rs`", 0, ""),
            ("(`src/{window,web/window}.rs`)", 0, ""),
            ("third_party/alpha/src/window.rs:12 and ./src/web/window.rs.", 0, ""),
            ("`web/window.rs`, src/window.rs", 0, ""),
            ("`src/{window, web/window}.rs`", 0, ""),
            ("`src/{window,\nweb/window}.rs`", 0, ""),
            ("`window.rs`", 1, both),  # two files end so
            ("the window module", 1, both),
            ("`my_window.rs`, `src/window.rs.orig`", 1, both),
        ):
            with self.subTest(record=record):
                self.write("alpha/PHOTON.md", f"# alpha\n\n{record}\n")
                self.check(code, expect=expect)

    def test_a_name_without_a_slash_counts_in_backticks_only(self) -> None:
        self.write("alpha/src/lib.rs", "// changed\n")
        self.write("alpha/LICENSE-APACHE", "Changed text\n")
        both = "does not name 2 changed file(s)"
        for record, code, expect in (
            ("Upstream serde lib.rs is fine. See the LICENSE-APACHE.", 1, both),
            ("An `odd` lib.rs and LICENSE-APACHE `here`.", 1, both),
            ("``` lib.rs", 1, both),
            ("`lib.rs`, `LICENSE-APACHE`", 0, ""),
            ("(`lib.rs` and\n`LICENSE-APACHE,\nthe text`)", 0, ""),
        ):
            with self.subTest(record=record):
                self.write("alpha/PHOTON.md", f"# alpha\n\n{record}\n")
                self.check(code, expect=expect)

    def test_staged_change_with_the_working_copy_put_back_is_judged(self) -> None:
        self.write("alpha/src/window.rs", "// staged\n")
        self.git("add", "third_party/alpha/src/window.rs")
        self.git("restore", "--worktree", "--source=HEAD", "third_party/alpha/src/window.rs")
        self.check(1, expect="does not name 1 changed file(s): src/window.rs.")

    def test_uncommitted_changes_are_judged(self) -> None:
        self.write("alpha/src/window.rs", "// staged\n")
        self.git("add", "third_party/alpha/src/window.rs")
        self.write("alpha/src/lib.rs", "// unstaged\n")
        self.write("alpha/src/untracked.rs", "// untracked\n")
        self.check(1, expect="does not name 3 changed file(s): src/lib.rs, src/untracked.rs, src/window.rs.")

    def test_files_unnamed_before_the_base_are_not_judged(self) -> None:
        self.write("alpha/src/lib.rs", "// an old change nobody recorded\n")
        self.commit()
        self.branch("origin/integration/0.6.9")
        self.commit()
        self.check(0)

    def test_deletion_must_be_named(self) -> None:
        self.git("rm", "-q", "third_party/alpha/src/window.rs")
        self.write("alpha/PHOTON.md", "# alpha\n\nReworded.\n")
        self.commit()
        self.check(1, expect="does not name 1 changed file(s): src/window.rs.")
        self.write("alpha/PHOTON.md", "# alpha\n\n`src/window.rs` is not copied.\n")
        self.check(0)

    def test_rename_must_name_both_paths(self) -> None:
        self.git("mv", "third_party/alpha/src/window.rs", "third_party/alpha/src/pane.rs")
        self.write("alpha/PHOTON.md", "# alpha\n\n`src/pane.rs`\n")
        self.commit()
        self.check(1, expect="does not name 1 changed file(s): src/window.rs.")
        self.write("alpha/PHOTON.md", "# alpha\n\n`src/window.rs` is now `src/pane.rs`.\n")
        self.check(0)

    # The crates.

    def test_new_crate_needs_its_record_and_licence_only(self) -> None:
        self.add_crate("beta")
        self.commit()
        self.check(0)
        self.git("rm", "-q", "third_party/beta/PHOTON.md", "third_party/beta/LICENSE-APACHE")
        out = self.check(1, expect="third_party/beta: missing non-empty PHOTON.md")
        self.assertIn("third_party/beta: missing non-empty LICENSE", out)

    def test_renamed_crate_is_judged_against_the_crate_it_came_from(self) -> None:
        third_party = self.repo / "third_party"
        self.git("mv", "third_party/alpha", "third_party/beta")
        self.check(0, expect="1 crate(s), 0 changed file(s)")
        self.write("beta/src/window.rs", "// changed\n")
        unrecorded = "third_party/beta (renamed from third_party/alpha): changed without updating"
        out = self.check(1, expect=unrecorded)
        self.assertIn("does not name 1 changed file(s): src/window.rs.", out)
        self.commit()
        self.check(1, expect=unrecorded)
        # Another package name, and a deletion.
        self.write("beta/Cargo.toml", '[package]\nname = "beta"\n')
        self.git("rm", "-qf", "third_party/beta/src/window.rs")
        self.write("beta/PHOTON.md", "# beta\n\nWas alpha.\n")
        self.check(1, expect="does not name 2 changed file(s): Cargo.toml, src/window.rs.")
        self.write("beta/PHOTON.md", "# beta\n\nWas alpha. `Cargo.toml`; `src/window.rs` is gone.\n")
        self.check(0)
        # Every file edited: the package name still says so. Moved without git.
        self.git("reset", "-q", "--hard", self.base)
        (third_party / "alpha").rename(third_party / "beta")
        self.write("beta/Cargo.toml", '[package]\nname = "alpha"\nversion = "2.0.0"\n')
        for path in ("beta/src/lib.rs", "beta/src/window.rs", "beta/PHOTON.md"):
            self.write(path, "changed\n")
        self.check(1, expect="does not name 3 changed file(s): Cargo.toml, src/lib.rs, src/window.rs.")

    def test_unrelated_crate_in_place_of_a_removed_one_is_new(self) -> None:
        self.git("rm", "-qr", "third_party/alpha")
        self.add_crate("beta")  # the same licence text
        self.commit()
        self.check(0)

    def test_empty_record_and_broken_licence_link_fail(self) -> None:
        self.write("alpha/PHOTON.md", "\n")
        licence = self.repo / "third_party/alpha/LICENSE-APACHE"
        licence.unlink()
        licence.symlink_to("../does-not-exist/LICENSE")
        out = self.check(1, expect="third_party/alpha: missing non-empty PHOTON.md")
        self.assertIn("third_party/alpha: missing non-empty LICENSE", out)

    def test_removed_crate_passes_but_a_lost_manifest_does_not_hide_one(self) -> None:
        self.git("rm", "-q", "third_party/alpha/Cargo.toml")
        self.check(1, expect="does not name 1 changed file(s): Cargo.toml.")
        self.git("rm", "-qr", "third_party/alpha")
        self.check(0, expect="0 crate(s)")

    def test_patches_are_their_own_record(self) -> None:
        self.write("patches/gst/0001.patch", "diff\n")
        self.commit()
        self.check(0)

    # The base.

    def test_nearest_base_wins_whatever_the_remote_is_called(self) -> None:
        self.write("alpha/src/lib.rs", "// merged into the integration branch, unrecorded\n")
        self.commit()
        self.branch("upstream/integration/0.7/next")
        self.commit()
        self.check(0, expect="merge base with upstream/integration/0.7/next, the nearest of 2 candidate")

    def test_explicit_base_wins(self) -> None:
        self.write("alpha/src/lib.rs", "// merged into the integration branch, unrecorded\n")
        near = self.commit()
        self.branch("origin/integration/0.6.9")
        self.commit()
        self.check(0)
        expect = f"base {self.base} is the merge base with origin/develop, the base given"
        self.check(1, "--base", "develop", expect=expect)
        self.check(1, expect=expect, THIRD_PARTY_BASE="develop")
        self.check(0, "--base", near, THIRD_PARTY_BASE="develop")

    def test_remote_branch_wins_over_a_tag_or_local_branch(self) -> None:
        self.write("alpha/src/lib.rs", "// unrecorded\n")
        self.commit()
        for name in ("develop", "origin/develop"):
            self.git("tag", name)
            self.git("branch", name)
        for base in ("develop", "origin/develop"):
            self.check(1, "--base", base, expect="merge base with origin/develop, the base given")
        self.branch("origin/HEAD")
        self.check(0, "--base", "HEAD", expect="merge base with HEAD,")

    def test_base_on_another_remote_is_suggested(self) -> None:
        self.branch("upstream/develop")
        self.git("update-ref", "-d", "refs/remotes/origin/develop")
        self.check(2, "--base", "develop", expect="but upstream/develop is: name it with its remote")
        self.check(0, "--base", "upstream/develop")

    def test_base_that_moved_on_is_compared_at_the_merge_base(self) -> None:
        self.write("alpha/src/lib.rs", "// somebody else's change\n")
        self.branch("origin/develop", self.commit())
        self.git("reset", "-q", "--hard", self.base)
        self.commit()
        self.check(0, "--base", "origin/develop")

    def test_no_usable_base_fails(self) -> None:
        self.check(2, "--base", "gone", expect="revision 'gone' is not in this clone")
        self.check(2, expect="has no base branch", GITHUB_EVENT_NAME="pull_request", THIRD_PARTY_BASE="")
        self.branch("origin/unrelated", self.git("commit-tree", "-m", "other root", "HEAD^{tree}"))
        self.check(2, "--base", "origin/unrelated", expect="no merge base between")
        self.git("update-ref", "-d", "refs/remotes/origin/develop")
        self.check(2, expect="no base given")

    def test_shallow_clone_fails(self) -> None:
        self.commit()
        clone = self.tmp / "clone"
        self.git("clone", "-q", "--depth", "1", self.repo.as_uri(), str(clone))
        self.repo = clone
        self.check(2, expect="this clone is shallow")
        self.check(2, "--base", "HEAD", expect="this clone is shallow")


if __name__ == "__main__":
    unittest.main()
