#!/usr/bin/env python3
"""Unit tests for scripts/check/check-protocol-pin-history.py."""
from __future__ import annotations

import os
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

CHECK_DIR = Path(__file__).resolve().parent
SCRIPT_PATH = CHECK_DIR / "check-protocol-pin-history.py"
HEAD_CHECK_PATH = CHECK_DIR / "check-protocol-contracts.sh"
MARKED = "chore(protocol): pin protocol"

# The caller's CI values and git redirections must not reach the throwaway repositories.
ENV = {
    key: value
    for key, value in os.environ.items()
    if not key.startswith(("GIT_", "PROTOCOL_")) and key != "PR_TITLE"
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

    def test_no_base_or_unknown_base_fails_closed(self) -> None:
        self.assert_exit(2, contains="no base to compare with")
        self.assert_exit(2, "--base", "nowhere", contains="is not in this clone")

    def test_shallow_clone_fails_closed(self) -> None:
        self.fx.commit("feat: something else")
        shallow = self.fx.root / "shallow"
        _git(self.fx.root, "clone", "-q", "--depth", "1", self.fx.repo.as_uri(), str(shallow))
        self.assert_exit(2, "--base", "HEAD", repo=shallow, contains="shallow")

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
