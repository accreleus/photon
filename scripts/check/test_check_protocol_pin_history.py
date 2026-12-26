#!/usr/bin/env python3
"""Unit tests for scripts/check/check-protocol-pin-history.py."""
from __future__ import annotations

import importlib.util
import os
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

CHECK_DIR = Path(__file__).resolve().parent
SCRIPT_PATH = CHECK_DIR / "check-protocol-pin-history.py"
HEAD_CHECK_PATH = CHECK_DIR / "check-protocol-contracts.sh"
MARKED = "chore(protocol): pin protocol"

# Loaded as a module too, for the tests that replace KNOWN_INCOHERENT.
sys.dont_write_bytecode = True
spec = importlib.util.spec_from_file_location("check_protocol_pin_history", SCRIPT_PATH)
assert spec is not None and spec.loader is not None
mod = importlib.util.module_from_spec(spec)
spec.loader.exec_module(mod)

# The caller's CI values and git redirections must not reach the throwaway repositories.
ENV = {
    key: value
    for key, value in os.environ.items()
    if not key.startswith(("GIT_", "GITHUB_", "PROTOCOL_")) and key != "PR_TITLE"
}
ENV.update(GIT_CONFIG_GLOBAL=os.devnull, GIT_CONFIG_NOSYSTEM="1")


def _git(repo: Path, *args: str) -> str:
    res = subprocess.run(["git", "-C", str(repo), *args], capture_output=True, text=True, check=True, env=ENV)
    return res.stdout.strip()


def _init_repo(root: Path, branch: str) -> Path:
    root.mkdir(parents=True, exist_ok=True)
    _git(root, "init", "-q", "-b", branch)
    _git(root, "config", "user.name", "Test User")
    _git(root, "config", "user.email", "test@example.invalid")
    _git(root, "config", "commit.gpgsign", "false")
    return root


class Fixture:
    """A superproject on `develop` pinning the middle one of three protocol revisions."""

    def __init__(self, root: Path) -> None:
        self.root = root
        self.repo = _init_repo(root / "repo", "develop")
        protocol = _init_repo(self.repo / "protocol", "main")
        revisions = []
        for n in range(3):
            (protocol / "openapi.yaml").write_text(f"version: {n}\n", encoding="utf-8")
            _git(protocol, "add", "openapi.yaml")
            _git(protocol, "commit", "-q", "-m", f"revision {n}")
            revisions.append(_git(protocol, "rev-parse", "HEAD"))
        self.old, self.current, self.new = revisions
        _git(protocol, "checkout", "-q", self.current)

        (self.repo / "scripts" / "check").mkdir(parents=True)
        shutil.copy(HEAD_CHECK_PATH, self.repo / "scripts" / "check")
        _git(self.repo, "add", "scripts/check")
        self.commit("init", gitlink=self.current, pin=self.current)
        _git(self.repo, "checkout", "-q", "-b", "feat/work")

    def commit(self, message: str, *, gitlink: str | None = None, pin: str | None = None) -> None:
        if gitlink:
            _git(self.repo, "update-index", "--add", "--cacheinfo", f"160000,{gitlink},protocol")
        if pin:
            label = f"git-{pin[:7]}"
            (self.repo / "protocol.pin").write_text(f"{label} {pin}\n", encoding="utf-8")
            (self.repo / "core" / "src").mkdir(parents=True, exist_ok=True)
            (self.repo / "core" / "src" / "lib.rs").write_text(
                f'pub const CONTRACT_VERSION: &str = "{label}";\n', encoding="utf-8"
            )
            _git(self.repo, "add", "protocol.pin", "core/src/lib.rs")
        _git(self.repo, "commit", "-q", "--allow-empty", "-m", message)

    def head(self) -> str:
        return _git(self.repo, "rev-parse", "HEAD")

    def checkout(self, *args: str) -> None:
        _git(self.repo, "checkout", "-q", *args)

    def remote_branch(self, name: str, rev: str) -> None:
        _git(self.repo, "update-ref", f"refs/remotes/origin/{name}", rev)

    def check(self, *args: str, repo: Path | None = None, env: dict[str, str] | None = None) -> tuple[int, str]:
        res = subprocess.run(
            [sys.executable, str(SCRIPT_PATH), "--repo", str(repo or self.repo), *args],
            capture_output=True,
            text=True,
            env={**ENV, **(env or {})},
        )
        return res.returncode, res.stdout + res.stderr

    def head_check(self) -> int:
        """The check of the checked-out revision that CI already had, unchanged."""
        _git(self.repo / "protocol", "checkout", "-q", _git(self.repo, "rev-parse", "HEAD:protocol"))
        script = self.repo / "scripts" / "check" / "check-protocol-contracts.sh"
        return subprocess.run(["bash", str(script)], capture_output=True, env=ENV).returncode


class CheckProtocolPinHistoryTest(unittest.TestCase):
    def setUp(self) -> None:
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.fx = Fixture(Path(tmp.name))

    def assert_exit(self, expected: int, *args: str, contains: str = "", **kwargs) -> str:
        code, output = self.fx.check(*args, **kwargs)
        self.assertEqual(code, expected, output)
        self.assertIn(contains, output)
        return output

    def test_clean_branch_passes(self) -> None:
        self.fx.commit("feat: something else")
        self.assert_exit(0, "--base", "develop", contains="1 commit(s)")

    def test_bad_then_restored_gitlink_fails_although_the_head_check_passes(self) -> None:
        self.fx.commit("feat: stale checkout", gitlink=self.fx.old)
        self.fx.commit("fix: restore it", gitlink=self.fx.current)
        self.assertEqual(self.fx.head_check(), 0)
        output = self.assert_exit(1, "--base", "develop", contains="feat: stale checkout")
        self.assertNotIn("fix: restore it", output)

    def test_backwards_move_fails_with_and_without_marker_although_the_head_check_passes(self) -> None:
        self.fx.commit("feat: both moved", gitlink=self.fx.old, pin=self.fx.old)
        self.assertEqual(self.fx.head_check(), 0)
        self.assert_exit(1, "--base", "develop", contains="or a descendant")
        self.assert_exit(1, "--base", "develop", "--title", MARKED, contains="or a descendant")

    def test_forward_move_needs_the_marker(self) -> None:
        self.fx.commit("feat: bump", gitlink=self.fx.new, pin=self.fx.new)
        self.assert_exit(1, "--base", "develop", contains="without the pin move marker")
        self.assert_exit(1, "--base", "develop", "--title", "feat(protocol): bump")
        self.assert_exit(1, "--base", "develop", "--title", "docs: chore(protocol): bump")
        self.assert_exit(0, "--base", "develop", "--title", MARKED)
        self.assert_exit(0, "--base", "develop", "--pin-move")

    def test_ci_values_come_from_the_environment(self) -> None:
        self.fx.commit("feat: bump", gitlink=self.fx.new, pin=self.fx.new)
        self.assert_exit(0, env={"PROTOCOL_BASE": "develop", "PR_TITLE": MARKED})
        self.assert_exit(0, env={"PROTOCOL_BASE": "develop", "PROTOCOL_PIN_MOVE": "true"})
        self.assert_exit(1, env={"PROTOCOL_BASE": "develop", "PROTOCOL_PIN_MOVE": "false"})

    def test_pin_alone_fails_coherence(self) -> None:
        self.fx.commit("chore: pin only", pin=self.fx.new)
        self.assert_exit(1, "--base", "develop", "--pin-move", contains="does not match protocol.pin")

    def test_branch_behind_a_pin_move_on_the_base_must_rebase(self) -> None:
        self.fx.commit("feat: something else")
        _git(self.fx.repo, "checkout", "-q", "develop")
        self.fx.commit("chore(protocol): bump", gitlink=self.fx.new, pin=self.fx.new)
        _git(self.fx.repo, "checkout", "-q", "feat/work")
        self.assert_exit(1, "--base", "develop", contains="rebase onto it")

    def test_remote_tracking_base_is_found_by_branch_name(self) -> None:
        _git(self.fx.repo, "update-ref", "refs/remotes/origin/release", "develop")
        self.assert_exit(0, "--base", "release")

    def test_unknown_base_fails_closed(self) -> None:
        self.assert_exit(2, "--base", "nowhere", contains="is not in this clone")

    def test_bad_commit_on_a_merged_side_branch_fails(self) -> None:
        self.fx.checkout("-b", "side")
        self.fx.commit("feat: stale checkout", gitlink=self.fx.old)
        self.fx.commit("fix: restore it", gitlink=self.fx.current)
        self.fx.checkout("feat/work")
        self.fx.commit("feat: something else")
        _git(self.fx.repo, "merge", "-q", "--no-ff", "--no-edit", "side")
        self.assert_exit(1, "--base", "develop", contains="feat: stale checkout")

    def test_criss_cross_does_not_report_a_move_the_base_already_has(self) -> None:
        self.fx.commit("feat: something else")
        ours = self.fx.head()
        self.fx.checkout("develop")
        self.fx.commit("chore(protocol): bump", gitlink=self.fx.new, pin=self.fx.new)
        bump = self.fx.head()
        _git(self.fx.repo, "merge", "-q", "--no-ff", "--no-edit", ours)
        self.fx.checkout("feat/work")
        _git(self.fx.repo, "merge", "-q", "--no-ff", "--no-edit", bump)
        bases = _git(self.fx.repo, "merge-base", "--all", "develop", "HEAD").split()
        self.assertEqual(sorted(bases), sorted([ours, bump]))
        self.assert_exit(0, "--base", "develop")

    def test_non_utf8_pin_fails_with_a_message(self) -> None:
        (self.fx.repo / "protocol.pin").write_bytes(b"git-\xff " + self.fx.current.encode() + b"\n")
        _git(self.fx.repo, "add", "protocol.pin")
        self.fx.commit("chore: broken pin")
        output = self.assert_exit(1, "--base", "develop", contains="protocol.pin is not UTF-8")
        self.assertNotIn("Traceback", output)

    def test_without_a_base_the_nearest_branch_wins(self) -> None:
        self.fx.remote_branch("develop", "develop")
        self.fx.commit("feat: both moved", gitlink=self.fx.old, pin=self.fx.old)
        self.fx.remote_branch("integration/1", "HEAD")
        self.fx.commit("feat: something else")
        output = self.assert_exit(0, contains="merge base with origin/integration/1,")
        self.assertIn("::notice", output)
        self.assertIn("1 commit(s), base", output)

    def test_without_a_base_the_head_is_itself_a_candidate(self) -> None:
        self.fx.remote_branch("develop", "develop")
        self.fx.commit("feat: something else")
        self.fx.remote_branch("main", "HEAD")
        self.assert_exit(0, contains="merge base with origin/main, the nearest of 2")

    def test_without_a_base_equal_distances_go_by_ref_name(self) -> None:
        for name in ("main", "integration/2", "integration/1"):
            self.fx.remote_branch(name, "develop")
        self.fx.commit("feat: something else")
        self.assert_exit(0, contains="merge base with origin/integration/1,")
        self.fx.remote_branch("develop", "develop")
        self.assert_exit(0, contains="merge base with origin/develop,")

    def test_without_a_base_the_merge_base_is_compared(self) -> None:
        self.fx.commit("feat: something else")
        self.fx.checkout("develop")
        self.fx.commit("chore(protocol): bump", gitlink=self.fx.new, pin=self.fx.new)
        self.fx.remote_branch("develop", "HEAD")
        self.fx.checkout("feat/work")
        self.assert_exit(0, contains="merge base with origin/develop,")

    def test_without_a_base_or_a_candidate_fails_closed(self) -> None:
        self.assert_exit(2, contains="no base given")
        unrelated = _git(self.fx.repo, "commit-tree", "-m", "unrelated", "HEAD^{tree}")
        self.fx.remote_branch("main", unrelated)
        self.assert_exit(2, contains="no base given")

    def test_explicit_base_beats_the_guess(self) -> None:
        self.fx.commit("feat: both moved", gitlink=self.fx.old, pin=self.fx.old)
        self.fx.remote_branch("main", "HEAD")
        self.assert_exit(0)
        output = self.assert_exit(1, "--base", "develop", contains="or a descendant")
        self.assertNotIn("::notice", output)

    def test_pull_request_base_is_never_guessed(self) -> None:
        self.fx.remote_branch("main", "HEAD")
        self.assert_exit(2, env={"GITHUB_EVENT_NAME": "pull_request"}, contains="not guessed")

    def test_the_only_known_exceptions_are_the_two_recorded_commits(self) -> None:
        self.assertEqual(
            mod.KNOWN_INCOHERENT,
            {
                "c20f6458a1c052d782e9ceb2b8a8cc3ec1096e4e",
                "4261ed8fa955d011e7dc34b8f2e56e8c6f944f37",
            },
        )

    def test_known_exception_passes_alone_and_hides_no_other_commit(self) -> None:
        self.fx.commit("docs: known accident", gitlink=self.fx.old)
        known = self.fx.head()
        self.fx.commit("fix: restore it", gitlink=self.fx.current)
        with mock.patch.dict(os.environ, ENV, clear=True), mock.patch.object(mod, "KNOWN_INCOHERENT", {known}):
            errors, notes, _ = mod.run_check(self.fx.repo, "develop", "HEAD", False)
            self.assertEqual(errors, [])
            self.assertEqual(len(notes), 1, notes)
            self.assertIn("docs: known accident", notes[0])

            self.fx.commit("feat: another accident", gitlink=self.fx.new)
            self.fx.commit("fix: restore that", gitlink=self.fx.current)
            errors, notes, _ = mod.run_check(self.fx.repo, "develop", "HEAD", False)
            self.assertEqual(len(errors), 1, errors)
            self.assertIn("feat: another accident", errors[0])
            self.assertEqual(len(notes), 1, notes)

    def test_shallow_clone_fails_closed(self) -> None:
        self.fx.commit("feat: something else")
        shallow = self.fx.root / "shallow"
        _git(self.fx.root, "clone", "-q", "--depth", "1", self.fx.repo.as_uri(), str(shallow))
        self.assert_exit(2, "--base", "HEAD", repo=shallow, contains="shallow")
        self.assert_exit(2, repo=shallow, contains="shallow")

    def test_missing_protocol_history_fails_closed(self) -> None:
        self.fx.commit("feat: bump", gitlink=self.fx.new, pin=self.fx.new)
        args = ("--base", "develop", "--pin-move")
        protocol = self.fx.repo / "protocol"
        shutil.rmtree(protocol)
        self.assert_exit(2, *args, contains="not initialized")
        _init_repo(protocol, "main")
        self.assert_exit(2, *args, contains="is missing")

    def test_shallow_protocol_fails_closed(self) -> None:
        self.fx.commit("feat: bump", gitlink=self.fx.new, pin=self.fx.new)
        protocol = self.fx.repo / "protocol"
        full = protocol.rename(self.fx.root / "full")
        _init_repo(protocol, "main")
        _git(full, "config", "uploadpack.allowAnySHA1InWant", "true")
        _git(protocol, "fetch", "-q", "--depth", "1", full.as_uri(), self.fx.current, self.fx.new)
        self.assert_exit(2, "--base", "develop", "--pin-move", contains="incomplete")


if __name__ == "__main__":
    unittest.main()
