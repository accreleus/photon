#!/usr/bin/env python3
"""Each workflow job that runs the build scripts of Photon's own libraries installs what those scripts ask for.

Usage: scripts/release/test_own_build_tools.py

The release lock names the build scripts (`built_by`), and each has its tools in a line `for tool in ...; do`.
gather-own-builds.sh runs them from the source archive's folders, so a job that gathers the source needs the
tools too, whether or not it builds the app with those libraries. Each tool must be one of macOS and its
command-line tools, or installed by an earlier step of the same job.

It reads the workflows as text and runs nothing. A tool that a build script uses without asking is not noticed.
"""
from __future__ import annotations

import json
import re
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
WORKFLOWS = sorted((ROOT / ".github" / "workflows").glob("*.yml"))
LOCK = json.loads((ROOT / "docs/licenses/gstreamer-macos-release-lock.json").read_text(encoding="utf-8"))
BUILT_BY = sorted(
    recipe["built_by"]
    for kind in ("patched_plugins", "rebuilt_libraries")
    for name, recipe in LOCK.get(kind, {}).items()
    if name != "_comment"
)
RUNS_THEM = re.compile(r"(?<![\w-])(?:gather-own-builds|gather-macos-source|" + "|".join(Path(b).stem for b in BUILT_BY) + r")\.sh\b")
INSTALLS = re.compile(r"(?:install-locked-gstreamer\.sh --yes|brew install)((?: +[\w.@+-]+)+)")
MACOS = set("brew clang curl install_name_tool make nm otool patch python3 shasum tar".split())
FORMULA = {"pkg-config": "pkgconf"}


def tools() -> set[str]:
    found: set[str] = set()
    for script in BUILT_BY:
        lists = re.findall(r"(?m)^for tool in ([\w. -]+); do$", (ROOT / script).read_text(encoding="utf-8"))
        if len(lists) != 1:
            raise AssertionError(f"{script} has {len(lists)} lists of its tools, not one")
        found |= set(lists[0].split())
    return found


def steps_of_jobs(workflow: str) -> list[tuple[str, list[str]]]:
    found = []
    for job in re.split(r"(?m)^(?=  [\w-]+:\s*$)", workflow.partition("\njobs:\n")[2]):
        if name := re.match(r"  ([\w-]+):", job):
            steps = re.split(r"(?m)^(?=      - )", job)[1:]  # without comments and printed text
            found.append((name[1], [re.sub(r"(?m)^\s*(?:#|echo ).*$", "", step) for step in steps]))
    return found


def check(workflow: str) -> tuple[int, list[str]]:
    """How many steps run the build scripts, and what is not installed before them."""
    runs, problems = 0, []
    for job, steps in steps_of_jobs(workflow):
        installed: set[str] = set()
        for step in steps:
            if RUNS_THEM.search(step):
                runs += 1
                for tool in sorted(tools() - MACOS):
                    if FORMULA.get(tool, tool) not in installed:
                        problems.append(f"{job}: a step needs {tool}, and no step before it installs {FORMULA.get(tool, tool)}")
            for names in INSTALLS.findall(step):
                installed |= set(names.split())
    return runs, problems


class OwnBuildToolsTest(unittest.TestCase):
    def test_every_job_that_runs_them_installs_their_tools(self) -> None:
        running = []
        for path in WORKFLOWS:
            runs, problems = check(path.read_text(encoding="utf-8"))
            running += [path.name] * bool(runs)
            self.assertEqual(problems, [], path.name)
        self.assertEqual(running, ["alpha-release.yml", "release.yml"])

    def test_a_job_without_one_of_them_is_refused(self) -> None:
        for name in ("alpha-release.yml", "release.yml"):
            text = (ROOT / ".github/workflows" / name).read_text(encoding="utf-8")
            for formula in ("pkgconf", "meson", "ninja"):
                with self.subTest(name, formula=formula):
                    less = re.sub(rf"(install-locked-gstreamer\.sh --yes.*?) {formula}\b", r"\1", text)
                    self.assertIn(f"installs {formula}", "\n".join(check(less)[1]))

    def test_another_job_or_a_later_step_does_not_count(self) -> None:
        run = "      - run: scripts/release/gather-own-builds.sh --check x\n"
        install = "      - run: brew install pkgconf meson ninja\n"
        head, other = "on: push\njobs:\n  one:\n    steps:\n", "  two:\n    steps:\n"
        self.assertEqual(check(head + install + run), (1, []))
        self.assertEqual(len(check(head + run + install)[1]), 3)
        self.assertEqual(len(check(head + install + other + run)[1]), 3)
        self.assertEqual(check(head + "      - run: scripts/release/test-gather-own-builds.sh\n"), (0, []))


if __name__ == "__main__":
    unittest.main()
