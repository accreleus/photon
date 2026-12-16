#!/usr/bin/env python3
"""Unit tests for scripts/check/check-third-party-docs.py."""
from __future__ import annotations

import importlib.util
import os
import subprocess
import tempfile
import unittest
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[2]
SCRIPT_PATH = REPO_ROOT / "scripts" / "check" / "check-third-party-docs.py"

spec = importlib.util.spec_from_file_location("check_third_party_docs", SCRIPT_PATH)
assert spec is not None and spec.loader is not None
mod = importlib.util.module_from_spec(spec)
spec.loader.exec_module(mod)


def _git(repo: Path, *args: str) -> str:
    res = subprocess.run(
        ["git", "-C", str(repo), *args],
        capture_output=True,
        text=True,
        check=True,
    )
    return res.stdout.strip()


def _init_repo(root: Path) -> Path:
    _git(root, "init", "-b", "develop")
    _git(root, "config", "user.name", "Test User")
    _git(root, "config", "user.email", "test@example.invalid")
    _git(root, "config", "commit.gpgsign", "false")
    return root


def _add_crate(repo: Path, name: str, *, photon_md: bool = True, license_name: str | None = "LICENSE-APACHE") -> Path:
    crate = repo / "third_party" / name
    (crate / "src").mkdir(parents=True, exist_ok=True)
    (crate / "Cargo.toml").write_text(f'[package]\nname = "{name}"\nversion = "0.1.0"\n', encoding="utf-8")
    (crate / "src" / "lib.rs").write_text("pub fn ok() {}\n", encoding="utf-8")
    if photon_md:
        (crate / "PHOTON.md").write_text(f"# {name}\n\nInitial provenance.\n", encoding="utf-8")
    if license_name is not None:
        (crate / license_name).write_text("Apache-2.0 text\n", encoding="utf-8")
    return crate


def _commit_all(repo: Path, msg: str) -> str:
    _git(repo, "add", "-A")
    _git(repo, "commit", "-m", msg)
    return _git(repo, "rev-parse", "HEAD")


class CheckThirdPartyDocsTest(unittest.TestCase):
    def test_clean_branch_passes_and_ignores_non_crate_dirs(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            repo = _init_repo(Path(tmp))
            _add_crate(repo, "alpha")
            patches = repo / "third_party" / "patches" / "gst"
            patches.mkdir(parents=True)
            (patches / "0001.patch").write_text("diff\n", encoding="utf-8")
            _commit_all(repo, "init")

            _git(repo, "checkout", "-b", "feat/unrelated")
            (patches / "0001.patch").write_text("diff v2\n", encoding="utf-8")
            _commit_all(repo, "update patch")

            code, _, errors = mod.run_check(repo)
            self.assertEqual(code, 0, errors)
            self.assertEqual(errors, [])

    def test_missing_photon_md_fails(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            repo = _init_repo(Path(tmp))
            _add_crate(repo, "alpha", photon_md=False)
            _commit_all(repo, "init")

            code, _, errors = mod.run_check(repo)
            self.assertEqual(code, 1)
            self.assertTrue(any("missing non-empty PHOTON.md" in e for e in errors), errors)

    def test_missing_or_broken_license_fails(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            repo = _init_repo(Path(tmp))
            _add_crate(repo, "alpha", license_name=None)
            crate_b = _add_crate(repo, "beta", license_name=None)
            os.symlink("../does-not-exist/LICENSE", crate_b / "LICENSE-APACHE")
            _commit_all(repo, "init")

            code, _, errors = mod.run_check(repo)
            self.assertEqual(code, 1)
            self.assertTrue(any("third_party/alpha: missing non-empty LICENSE" in e for e in errors), errors)
            self.assertTrue(any("third_party/beta: missing non-empty LICENSE" in e for e in errors), errors)

    def test_crate_change_without_photon_md_fails(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            repo = _init_repo(Path(tmp))
            crate = _add_crate(repo, "alpha")
            _commit_all(repo, "init")

            _git(repo, "checkout", "-b", "feat/edit-crate")
            (crate / "src" / "lib.rs").write_text("pub fn ok() { /* changed */ }\n", encoding="utf-8")
            _commit_all(repo, "edit crate without PHOTON.md")

            code, _, errors = mod.run_check(repo)
            self.assertEqual(code, 1)
            self.assertTrue(
                any("third_party/alpha: changed without updating third_party/alpha/PHOTON.md" in e for e in errors),
                errors,
            )

    def test_unstaged_and_untracked_changes_without_photon_md_fail(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            repo = _init_repo(Path(tmp))
            crate_a = _add_crate(repo, "alpha")
            crate_b = _add_crate(repo, "beta")
            _commit_all(repo, "init")

            _git(repo, "checkout", "-b", "feat/worktree-edits")
            (crate_a / "src" / "lib.rs").write_text("pub fn ok() { /* unstaged */ }\n", encoding="utf-8")
            (crate_b / "src" / "extra.rs").write_text("pub fn extra() {}\n", encoding="utf-8")

            code, _, errors = mod.run_check(repo)
            self.assertEqual(code, 1)
            self.assertTrue(any("third_party/alpha:" in e for e in errors), errors)
            self.assertTrue(any("third_party/beta:" in e for e in errors), errors)

    def test_crate_change_with_photon_md_passes(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            repo = _init_repo(Path(tmp))
            crate = _add_crate(repo, "alpha")
            _commit_all(repo, "init")

            _git(repo, "checkout", "-b", "feat/edit-with-doc")
            (crate / "src" / "lib.rs").write_text("pub fn ok() { /* changed */ }\n", encoding="utf-8")
            (crate / "PHOTON.md").write_text("# alpha\n\nDocumented change.\n", encoding="utf-8")
            _commit_all(repo, "edit crate and PHOTON.md")

            code, _, errors = mod.run_check(repo)
            self.assertEqual(code, 0, errors)
            self.assertEqual(errors, [])

    def test_one_documented_and_one_undocumented_crate_fails(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            repo = _init_repo(Path(tmp))
            crate_a = _add_crate(repo, "alpha")
            crate_b = _add_crate(repo, "beta")
            _commit_all(repo, "init")

            _git(repo, "checkout", "-b", "feat/two-crates")
            (crate_a / "src" / "lib.rs").write_text("// a\n", encoding="utf-8")
            (crate_a / "PHOTON.md").write_text("# alpha updated\n", encoding="utf-8")
            (crate_b / "src" / "lib.rs").write_text("// b\n", encoding="utf-8")
            _commit_all(repo, "update alpha with doc, beta without")

            code, _, errors = mod.run_check(repo)
            self.assertEqual(code, 1)
            self.assertEqual(len(errors), 1, errors)
            self.assertIn("third_party/beta:", errors[0])

    def test_prefers_closer_origin_develop_over_stale_local_develop(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            repo = _init_repo(Path(tmp))
            crate = _add_crate(repo, "alpha")
            _commit_all(repo, "base on stale local develop")

            # Advance a simulated origin/develop ref with an undocumented commit already on develop.
            _git(repo, "checkout", "-b", "tmp-origin")
            (crate / "src" / "lib.rs").write_text("// already merged to origin/develop\n", encoding="utf-8")
            origin_sha = _commit_all(repo, "merged upstream")
            _git(repo, "update-ref", "refs/remotes/origin/develop", origin_sha)

            # Branch off origin/develop without touching third_party.
            _git(repo, "checkout", "-b", "feat/clean", origin_sha)
            (repo / "README.md").write_text("hi\n", encoding="utf-8")
            _commit_all(repo, "unrelated commit")

            code, _, errors = mod.run_check(repo)
            self.assertEqual(code, 0, errors)

    def test_no_develop_ref_warns_locally_and_fails_in_ci(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            repo = Path(tmp)
            _git(repo, "init", "-b", "main")
            _git(repo, "config", "user.name", "Test User")
            _git(repo, "config", "user.email", "test@example.invalid")
            _git(repo, "config", "commit.gpgsign", "false")
            _add_crate(repo, "alpha")
            _commit_all(repo, "init")

            saved = os.environ.pop("CI", None)
            try:
                code, messages, errors = mod.run_check(repo)
                self.assertEqual(code, 0, errors)
                self.assertTrue(any("warning" in m for m in messages), messages)

                os.environ["CI"] = "true"
                code, _, errors = mod.run_check(repo)
                self.assertEqual(code, 1)
                self.assertTrue(any("fetch-depth" in e for e in errors), errors)
            finally:
                os.environ.pop("CI", None)
                if saved is not None:
                    os.environ["CI"] = saved

    def test_real_repo_passes(self) -> None:
        code, _, errors = mod.run_check(REPO_ROOT)
        self.assertEqual(code, 0, errors)


if __name__ == "__main__":
    unittest.main()
