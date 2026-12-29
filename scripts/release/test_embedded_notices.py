#!/usr/bin/env python3
"""Unit tests for scripts/release/embedded_notices.py."""
from __future__ import annotations

import hashlib
import io
import re
import sys
import tempfile
import unittest
from contextlib import redirect_stderr
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(REPO_ROOT / "scripts" / "release"))

import embedded_notices as mod  # noqa: E402

LICENSES = REPO_ROOT / "packaging" / "licenses"
TSV = LICENSES / "embedded-notices.tsv"
SEP = "=" * 80
FORK = "<https://github.com/pierreaubert/sotf-3rdparties>"
KIT = "<https://github.com/pierreaubert/gpui-toolkit>"
BARE_APACHE = (
    "                                 Apache License\n"
    "                           Version 2.0, January 2004\n\n"
    "   2. Grant of Copyright License. Subject to the terms and conditions of\n\n"
    "   END OF TERMS AND CONDITIONS\n\n"
    "   Copyright [yyyy] [name of copyright owner]\n"
)
ISC = "Copyright 2025-2025 Pierre F. Aubert\n\nPermission to use, copy, modify...\n"


def section(title: str, crates: list[str], body: str) -> str:
    return f"{title}\n\nUsed by:\n" + "".join(f"  - {c}\n" for c in crates) + f"\n{body}"


def document(*sections: str) -> str:
    return "Licences in use:\n" + "".join(f"\n{SEP}\n{s}" for s in sections)


def old_output(*, web: bool = False) -> str:
    """The shape of the notices before this check, with the crates each build lists."""
    zed = (LICENSES / "vendor/zed-1.25.2/LICENSE-APACHE").read_text(encoding="utf-8")
    bare = [
        "sotf-collections 0.1.0",
        "sotf-derive_refineable 0.1.0",
        "sotf-gpui-toolkit-gpui 0.2.4",
        "sotf-gpui_shared_string 0.1.0",
        "sotf-gpui_util 0.1.0",
        "sotf-refineable 0.1.0",
    ]
    good = ["sotf-gpui-toolkit-gpui-macros 0.1.0", "sotf-gpui-toolkit-scheduler 0.1.0"]
    if web:
        good.append(f"{mod.WEB_CRATE} 0.1.0")
    # /play compiles the copy in third_party/gpui_wgpu, whose licence file is repaired.
    (good if web else bare).append("sotf-gpui-toolkit-gpui-wgpu 0.1.3")
    return document(
        section("Apache License 2.0 (Apache-2.0)", ["plain 0.17.14 <https://x.invalid>"], BARE_APACHE),
        section("Apache License 2.0 (Apache-2.0)", [f"{c} {FORK}" for c in bare], BARE_APACHE),
        section("Apache License 2.0 (Apache-2.0)", [f"{c} {FORK}" for c in good], zed),
        section("ISC License (ISC)", [f"gpui-ui-kit 0.11.1 {KIT}"], ISC),
        section("MIT License (MIT)", ["png 1.0.0"], "Copyright (c) 2020 Someone\r\n\r\nText\r\n"),
    )


def every_crate(rows: list[mod.Row]) -> tuple[str, frozenset[tuple[str, str]]]:
    """An output that lists each crate that has a row, and the names that are no crates."""
    keys = {(r.crate, "1.2.3" if r.version == "*" else r.version, r.spdx_id, r.kind) for r in rows}
    linked = {(c, v) for c, v, _, _ in keys if c.startswith("rust-std")}
    bare = sorted({f"{c} {v} {FORK}" for c, v, _, kind in keys if kind == "licence"})
    rest = {f"{c} {v} <https://x.invalid>" for c, v, _, _ in keys if (c, v) not in linked}
    rest -= {f"{c} {v} <https://x.invalid>" for c, v, _, kind in keys if kind == "licence"}
    zed = [f"{c} {FORK}" for c in ("sotf-gpui-toolkit-scheduler 0.1.0", f"{mod.WEB_CRATE} 0.1.0")]
    zed += [c for c in sorted(rest) if c.split()[0] in mod.ZED_CRATES]
    text = (LICENSES / "vendor/zed-1.25.2/LICENSE-APACHE").read_text(encoding="utf-8")
    return (
        document(
            section("Apache License 2.0 (Apache-2.0)", bare, BARE_APACHE),
            section("Apache License 2.0 (Apache-2.0)", zed, text),
            section("MIT License (MIT)", sorted(rest - set(zed)), "Copyright (c) 2020 Someone\n"),
        ),
        frozenset(linked),
    )


class EmbeddedNoticesTest(unittest.TestCase):
    def setUp(self) -> None:
        self.rows = mod.load_rows(TSV)

    def test_old_output_fails_for_each_missing_notice(self) -> None:
        for web in (False, True):
            with self.subTest(web=web):
                errors = "\n".join(mod.find_missing(old_output(web=web)))
                for crate in ("sotf-collections", "sotf-gpui-toolkit-gpui", "sotf-refineable"):
                    self.assertIn(f"{crate} 0.", errors)
                self.assertIn(mod.ZED_LINE, errors)
                self.assertIn(mod.ORBS_LINE, errors)
                self.assertIn(mod.MICROSOFT_LINE, errors)
                self.assertNotIn("plain 0.17.14", errors)

    def test_applied_output_passes_and_loses_nothing(self) -> None:
        for web in (False, True):
            with self.subTest(web=web):
                old = old_output(web=web)
                new = mod.apply_rows(old, self.rows)
                self.assertEqual(mod.find_missing(new), [])
                used_by = [line for line in old.split("\n") if line.startswith("  - ")]
                self.assertEqual(
                    sorted(used_by),
                    sorted(line for line in new.split("\n") if line.startswith("  - ")),
                )
                self.assertIn("Copyright (c) 2020 Someone\r\n\r\nText\r\n", new)
                self.assertIn("plain 0.17.14", new)
                # All Zed crates share the one section that had the right text already.
                zed = [p for p in new.split(mod.SECTION_SEP) if p.startswith("Apache License 2.0")]
                self.assertEqual("".join(zed).count(mod.ZED_LINE), 1)
                self.assertEqual(new.count(mod.MICROSOFT_LINE), 1)
                self.assertEqual(new.count(mod.ORBS_LINE), 1)
                self.assertEqual(mod.apply_rows(new, self.rows), new)

    def test_removing_any_one_row_fails(self) -> None:
        old, linked = every_crate(self.rows)
        self.assertEqual(mod.find_missing(mod.apply_rows(old, self.rows, linked), linked), [])
        for i, row in enumerate(self.rows):
            with self.subTest(kind=row.kind, crate=row.crate, covers=row.covers):
                new = mod.apply_rows(old, self.rows[:i] + self.rows[i + 1 :], linked)
                errors = mod.find_missing(new, linked)
                self.assertGreaterEqual(len(errors), 1)
                for error in errors:
                    self.assertTrue(error.startswith(f"{row.crate} "), error)

    def test_every_embedded_row_is_required_and_has_its_own_line(self) -> None:
        with_rows = {r.crate for r in self.rows if r.kind != "licence"}
        # gpui-windows is in no output Photon ships.
        required = set(mod.EMBEDDED_LINES)
        self.assertEqual(with_rows | {"sotf-gpui-toolkit-gpui-windows"}, required)

    def test_a_web_row_is_for_play_only(self) -> None:
        web_rows = [r for r in self.rows if r.web_only]
        self.assertEqual({r.crate for r in web_rows}, set(mod.WEB_LINES))
        for web in (False, True):
            with self.subTest(web=web):
                new = mod.apply_rows(old_output(web=web), self.rows)
                self.assertEqual("Project: gpui-mobile, " in new, web)
                without = [r for r in self.rows if not r.web_only]
                errors = mod.find_missing(mod.apply_rows(old_output(web=web), without))
                self.assertEqual(len(errors), len(web_rows) if web else 0, errors)
        # The linked standard library marks /play too, should that crate be listed under another name.
        version = next(r.version for r in self.rows if r.crate == "rust-std-wasm32")
        linked = frozenset({("rust-std-wasm32", version)})
        for crate in ("renamed-web", "exr"):
            doc = old_output(web=True).replace(f"{mod.WEB_CRATE} ", f"{crate} ")
            self.assertIn("Project: gpui-mobile, ", mod.apply_rows(doc, self.rows, linked))
            self.assertIn("Project: gpui-mobile, ", "\n".join(mod.find_missing(doc, linked)))
        # The crate that tells the two apart is in the one lock file and not in the other.
        for shell, found in (("photon", False), ("photon-web", True)):
            lock = (REPO_ROOT / "shells" / shell / "Cargo.lock").read_text(encoding="utf-8")
            self.assertEqual(f'name = "{mod.WEB_CRATE}"\n' in lock, found, shell)

    def test_a_version_without_the_lines_is_named_and_no_other_passes(self) -> None:
        for crate, without in sorted(mod.WITHOUT_LINES):
            versions = [r.version for r in self.rows if r.crate == crate]
            crates = [f"{crate} {v}" for v in dict.fromkeys([*versions, without])]
            with self.subTest(crate=crate):
                self.assertNotIn(without, versions)
                doc = document(section("MIT License (MIT)", crates, "Copyright (c) 2020 Someone\n"))
                self.assertEqual(mod.find_missing(mod.apply_rows(doc, self.rows)), [])
                # A new version of either one stops the build.
                for old in (versions[0], without):
                    bumped = doc.replace(f"  - {crate} {old}\n", f"  - {crate} 99.0.0\n")
                    errors = mod.find_missing(mod.apply_rows(bumped, self.rows), rows=self.rows)
                    self.assertTrue(errors)
                    self.assertIn(f"Look at that code in {crate} 99.0.0", errors[0])
                    self.assertIn("WITHOUT_LINES", errors[0])

    def test_a_crate_list_that_cannot_be_read_fails(self) -> None:
        core = section("MIT License (MIT)", ["quasar-client-core 0.6.0"], "Copyright (c) 2026 Photon\n")
        other = section("ISC License (ISC)", ["untrusted 0.9.0"], ISC)
        good = document(core, other) + f"\n{SEP}\nPhoton (MIT)\n\nMIT License\n"
        self.assertEqual(mod.check_crate_list(good), [])
        self.assertEqual(mod.check_crate_list(mod.apply_rows(good, self.rows)), [])
        for name, bad, error in (
            ("empty", "", "no crate"),
            ("no sections", "Licences in use:\n", "no crate"),
            ("renamed list", good.replace("Used by:", "Used in:"), "no crate"),
            ("one list renamed", good.replace("Used by:", "Used in:", 1), "'MIT License (MIT)'"),
            ("one list empty", good.replace("  - untrusted 0.9.0\n", ""), "'ISC License (ISC)'"),
            ("one separator lost", good.replace(f"{SEP}\nISC", "ISC"), "second list of crates"),
            ("other separator", good.replace(SEP, "-" * 80), "no crate"),
            ("other build", document(other), "quasar-client-core is not among the 1 crates"),
        ):
            with self.subTest(name), tempfile.TemporaryDirectory() as tmp:
                self.assertIn(error, "\n".join(mod.check_crate_list(bad)))
                notices = Path(tmp) / "notices.txt"
                notices.write_text(bad, encoding="utf-8")
                for args in ([], ["--apply", str(TSV)]):
                    with redirect_stderr(io.StringIO()):
                        self.assertEqual(mod.main([*args, str(notices)]), 1)
                self.assertEqual(notices.read_text(encoding="utf-8"), bad)
        self.assertEqual(mod.check_crate_list(document(other), "untrusted"), [])

    def test_a_holder_line_can_say_where_its_code_is_from(self) -> None:
        crates = ["accesskit_unix 0.24.1"]
        doc = document(section("MIT License (MIT)", crates, "Copyright (c) 2020 Someone\n"))
        new = mod.apply_rows(doc, self.rows)
        self.assertIn("(MIT): src/executor.rs, derived from zbus: Copyright 2024 Zeeshan Ali Khan.", new)
        self.assertEqual(mod.find_missing(new), [])

    def test_standard_library_needs_the_notices_of_the_linked_version(self) -> None:
        doc = document(section("MIT License (MIT)", ["png 1.0.0"], "Copyright (c) 2020 Someone\n"))
        version = next(r.version for r in self.rows if r.crate == "rust-std")
        linked = frozenset({("rust-std", version)})
        new = mod.apply_rows(doc, self.rows, linked)
        self.assertEqual(mod.find_missing(new, linked), [])
        self.assertIn(f"  * rust-std {version}: ", new)
        self.assertNotIn("rust-std-wasm32", new)
        other = frozenset({("rust-std", "1.999.0")})
        errors = mod.find_missing(mod.apply_rows(doc, self.rows, other), other)
        self.assertIn("rust-std 1.999.0", errors[0])

    def test_rows_match_the_pinned_toolchain(self) -> None:
        """The version the build scripts pin has rows; a new pin fails here, before a release does."""
        pins = {}
        for script, pattern in (
            ("scripts/build/photon-macos-app.sh", r'^TOOLCHAIN="\$\{PHOTON_RUST_TOOLCHAIN:-(.*)\}"$'),
            ("scripts/web/build-play.sh", r'^TOOLCHAIN="\$\{PHOTON_RUST_TOOLCHAIN:-(.*)\}"$'),
            ("scripts/build/photon-build.sh", r"^TOOLCHAIN=([0-9.]+)$"),
        ):
            pin = re.search(pattern, (REPO_ROOT / script).read_text(encoding="utf-8"), re.MULTILINE)
            self.assertIsNotNone(pin, script)
            pins[script] = pin[1]
            # The Flatpak is built with another version, so there are rows for more than the pin.
            self.assertIn(pin[1], {r.version for r in self.rows if r.crate == "rust-std"}, script)
        self.assertEqual(
            {r.version for r in self.rows if r.crate == "rust-std-wasm32"}, {pins["scripts/web/build-play.sh"]}
        )

    def test_rows_match_the_locked_commits(self) -> None:
        """A new commit of a git dependency fails here, before a release does."""
        commits = mod.load_commits(TSV)
        for shell in ("photon", "photon-web"):
            lock = (REPO_ROOT / "shells" / shell / "Cargo.lock").read_text(encoding="utf-8")
            self.assertIn("git+https://", lock)
            self.assertEqual(mod.check_commits(lock, commits), [], shell)
        # A row whose source is in one of those repositories names the same commit.
        for row in self.rows:
            for (crate, repository), commit in commits.items():
                if crate == "*" and row.source.startswith(f"{repository}@"):
                    self.assertTrue(row.source.startswith(f"{repository}@{commit}:"), row.source)

    def test_another_commit_of_the_same_version_fails(self) -> None:
        def package(name: str, source: str) -> str:
            return f'[[package]]\nname = "{name}"\nversion = "0.2.4"\n{source}\n'

        fork, a, b, c = "https://x.invalid/fork", "a" * 40, "b" * 40, "c" * 40
        commits = {("*", fork): a, ("old", fork): b}
        same = package("one", f'source = "git+{fork}?rev={a}#{a}"')
        same += package("old", f'source = "git+{fork}.git#{b}"')
        same += package("path", "dependencies = []")
        same += package("registry", 'source = "registry+https://github.com/rust-lang/crates.io-index"')
        self.assertEqual(mod.check_commits(same, commits), [])
        moved = same + package("two", f'source = "git+{fork}#{c}"')
        moved += package("three", f'source = "git+{fork}#{c}"')
        errors = mod.check_commits(moved, commits)
        self.assertEqual(len(errors), 1)
        self.assertTrue(errors[0].startswith(f"three, two: locked at {c} of {fork}"), errors[0])
        self.assertIn(f"{fork}/compare/{a}...{c}", errors[0])
        # The exception for one crate is for that crate only.
        self.assertEqual(len(mod.check_commits(package("one", f'source = "git+{fork}#{b}"'), commits)), 1)
        self.assertIn("no commit row", mod.check_commits(same, {})[0])

    def test_embedded_sections_stand_before_photons_own_licence(self) -> None:
        doc = old_output() + f"\n{SEP}\nPhoton (MIT)\n\nMIT License\n"
        new = mod.apply_rows(doc, self.rows)
        self.assertTrue(new.split(mod.SECTION_SEP)[-1].startswith("Photon (MIT)\n"))
        self.assertEqual(new.count("Photon (MIT)"), 1)

    def test_holder_rows_share_one_section(self) -> None:
        new = mod.apply_rows(every_crate(self.rows)[0], self.rows)
        self.assertEqual(new.count(mod.HOLDER_TITLE), 1)
        self.assertIn("  * lazy_static 1.5.1 (MIT or Apache-2.0): src/inline_lazy.rs: Copyright 2016", new)

    def test_text_without_a_copyright_line_says_so(self) -> None:
        new = mod.apply_rows(every_crate(self.rows)[0], self.rows)
        above = new.split("Copyright line: none in this file.")[:-1]
        self.assertEqual(len(above), 2)
        for project in ("BrainiumLLC/display-link", "fschutt/fastblur"):
            self.assertEqual(sum(project in text[-200:] for text in above), 1, project)

    def test_copyright_lines(self) -> None:
        for line in (
            "Copyright (c) 2016 Someone",
            "// Copyright 2015 The Chromium Authors.",
            "Copyright Mike Bostock, 2012-2016",
            "Copyright © 1991-2024 Unicode, Inc.",
        ):
            self.assertRegex(line, mod.COPYRIGHT_RE)
        for line in (
            "   Copyright [yyyy] [name of copyright owner]",
            "Copyright (c) <year> <copyright holders>",
            "Copyright notice and this permission notice",
            "COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM",
            "   2. Grant of Copyright License. Subject to",
        ):
            self.assertNotRegex(line, mod.COPYRIGHT_RE)

    def test_licence_row_makes_its_own_section_when_none_has_the_text(self) -> None:
        doc = document(
            section("Apache License 2.0 (Apache-2.0)", [f"sotf-gpui_util 0.1.0 {FORK}"], BARE_APACHE),
            section("MIT License (MIT)", ["png 1.0.0"], "Copyright (c) 2020 Someone\n"),
        )
        new = mod.apply_rows(doc, self.rows)
        self.assertEqual(mod.find_missing(new), [])
        self.assertEqual(new.count(SEP), 2)
        self.assertNotIn("[yyyy]", new)
        self.assertLess(new.index("sotf-gpui_util"), new.index("png 1.0.0"))

    def test_rows_for_absent_crates_are_skipped(self) -> None:
        doc = document(section("MIT License (MIT)", ["png 1.0.0"], "Copyright (c) 2020 Someone\n"))
        self.assertEqual(mod.apply_rows(doc, self.rows), doc)
        self.assertEqual(mod.find_missing(doc), [])

    def test_a_version_without_a_row_fails_the_check(self) -> None:
        old = old_output().replace("gpui-ui-kit 0.11.1", "gpui-ui-kit 0.12.0")
        errors = mod.find_missing(mod.apply_rows(old, self.rows))
        self.assertTrue(errors)
        self.assertIn("gpui-ui-kit 0.12.0", errors[0])

    def test_the_error_names_the_row_and_the_source_file(self) -> None:
        crates = ["uuid 9.0.0", "libm 9.0.0", "sotf-gpui-toolkit-gpui-windows 1.0.0"]
        zed = (LICENSES / "vendor/zed-1.25.2/LICENSE-APACHE").read_text(encoding="utf-8")
        doc = document(section("Apache License 2.0 (Apache-2.0)", crates, zed))
        found = mod.find_missing(doc, rows=self.rows)
        errors = {c.split()[0]: [e for e in found if e.startswith(c)][0] for c in crates}
        lines = TSV.read_text(encoding="utf-8").splitlines()
        for crate, old, file in (("uuid", "1.29.2", "src/lib.rs"), ("libm", "0.2.16", "src/math/exp2.rs")):
            lineno = int(re.search(r"Line (\d+) of embedded-notices.tsv", errors[crate])[1])
            self.assertIn(f"\t{crate}\t{old}\t", lines[lineno - 1])
            for part in (f"{crate} {old}: {file}", f"in {crate} 9.0.0", "https://"):
                self.assertIn(part, errors[crate])
        self.assertIn("No row has it", errors["sotf-gpui-toolkit-gpui-windows"])

    def test_unknown_gpui_crate_under_bare_apache_fails(self) -> None:
        for crate in (f"sotf-gpui-new 0.1.0 {FORK}", "gpui-new 0.1.0", f"other 0.1.0 {FORK}"):
            with self.subTest(crate=crate):
                title = "Apache License 2.0 (Apache-2.0)"
                errors = mod.find_missing(document(section(title, [crate], BARE_APACHE)))
                self.assertEqual(len(errors), 1)
                self.assertIn(crate.split()[0], errors[0])
                fine = document(section(title, [crate], "Copyright 2024 Someone\n" + BARE_APACHE))
                self.assertEqual(mod.find_missing(fine), [])

    def test_a_notice_for_another_crate_does_not_count(self) -> None:
        new = mod.apply_rows(old_output(), self.rows)
        new = new.replace("  * sotf-gpui-toolkit-gpui-wgpu 0.1.3: ", "  * something-else 0.1.3: ")
        errors = mod.find_missing(new)
        self.assertEqual(len(errors), 1)
        self.assertIn("sotf-gpui-toolkit-gpui-wgpu 0.1.3", errors[0])

    def test_unparsed_used_by_line_raises(self) -> None:
        doc = document(section("MIT License (MIT)", ["not-a-crate-line"], "text\n"))
        with self.assertRaises(ValueError):
            mod.find_missing(doc)

    def test_tsv_errors(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp)
            (base / "L").write_bytes(b"Copyright 2024 X\r\n")
            sha = hashlib.sha256(b"Copyright 2024 X\r\n").hexdigest()
            tsv = base / "rows.tsv"
            good = f"embedded\ta\t1.0\tMIT\tL\t{sha}\tsrc/a.rs\tsource\n"
            tsv.write_text(good, encoding="utf-8")
            self.assertEqual(mod.load_rows(tsv)[0].text, "Copyright 2024 X\n")
            for bad in (
                good.replace(sha, "0" * 64),
                good.replace("\tL\t", "\tmissing\t"),
                good.replace("embedded", "other"),
                good.replace("\tsource", ""),
                good + good,
            ):
                with self.subTest(bad=bad):
                    tsv.write_text(bad, encoding="utf-8")
                    with self.assertRaises(ValueError):
                        mod.load_rows(tsv)

    def test_command_line_fails_for_another_commit(self) -> None:
        lock = (REPO_ROOT / "shells/photon/Cargo.lock").read_text(encoding="utf-8")
        with tempfile.TemporaryDirectory() as tmp:
            notices, moved = Path(tmp) / "notices.txt", Path(tmp) / "Cargo.lock"
            notices.write_bytes(old_output().encode("utf-8"))
            moved.write_text(lock.replace("#eb292cf5", "#eb292cf6"), encoding="utf-8")
            args = ["--root", "gpui-ui-kit", "--apply", str(TSV), "--lock"]
            self.assertEqual(mod.main([*args, str(REPO_ROOT / "shells/photon/Cargo.lock"), str(notices)]), 0)
            err = io.StringIO()
            with redirect_stderr(err):
                self.assertEqual(mod.main([*args, str(moved), str(notices)]), 1)
            self.assertIn("gpui-ui-kit", err.getvalue())

    def test_command_line(self) -> None:
        root = ["--root", "gpui-ui-kit"]
        with tempfile.TemporaryDirectory() as tmp:
            notices = Path(tmp) / "notices.txt"
            notices.write_bytes(old_output().encode("utf-8"))
            err = io.StringIO()
            with redirect_stderr(err):
                self.assertEqual(mod.main([*root, str(notices)]), 1)
            self.assertIn("ERROR: sotf-gpui_util 0.1.0", err.getvalue())
            self.assertEqual(mod.main([*root, "--apply", str(TSV), str(notices)]), 0)
            self.assertEqual(mod.main([*root, str(notices)]), 0)
            self.assertIn(b"Someone\r\n\r\nText\r\n", notices.read_bytes())

    def test_real_rows(self) -> None:
        self.assertEqual(len([r for r in self.rows if r.kind == "licence"]), 7)
        kit = (REPO_ROOT / "third_party/gpui_ui_kit/src/thinking_orb/LICENSE").read_bytes()
        self.assertEqual((LICENSES / "vendor/thinking-orbs-0.3.1/LICENSE").read_bytes(), kit)


if __name__ == "__main__":
    unittest.main()
