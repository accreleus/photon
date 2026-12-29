#!/usr/bin/env python3
"""Unit tests for scripts/release/notice_sweep.py."""
from __future__ import annotations

import io
import json
import sys
import tempfile
import unittest
from contextlib import redirect_stderr
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(REPO_ROOT / "scripts" / "release"))

import notice_sweep as mod  # noqa: E402

SEP = "=" * 80
MIT = "Permission is hereby granted, free of charge, to any\nperson obtaining a copy...\n"
COPYING = (
    "Copyright 2012-2016 The Rust Project Developers.\n"
    "Copyright 2016-2026 Frank Denis.\n\n"
    "Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or\n"
    "http://www.apache.org/licenses/LICENSE-2.0> or the MIT license\n"
)


def notices(body: str, *crates: str) -> str:
    used = "".join(f"  - {c}\n" for c in crates)
    return f"Licences in use:\n\n{SEP}\nMIT License (MIT)\n\nUsed by:\n{used}\n{body}"


class NoticeSweepTest(unittest.TestCase):
    def setUp(self) -> None:
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.packages: dict[tuple[str, str], list[tuple[Path, str]]] = {}

    def crate(self, name: str, files: dict[str, str], source: str = "registry+x") -> None:
        crate_dir = self.root / name
        for rel, text in {"Cargo.toml": "", **files}.items():
            path = crate_dir / rel
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(text, encoding="utf-8")
        self.packages[(name.rsplit("/", 1)[-1], "1.0.4")] = [(crate_dir, source)]

    def errors(self, text: str, audited: tuple[str, ...] = (), prepended: tuple[str, ...] = ()):
        return mod.sweep(
            text,
            self.packages,
            {(c, "1.0.4") for c in audited},
            {(c, "1.0.4") for c in prepended},
        )[0]

    def test_siphasher_holders_in_copying(self) -> None:
        self.crate("siphasher", {"COPYING": COPYING, "LICENSE-MIT": MIT})
        errors = self.errors(notices(MIT, "siphasher 1.0.4"))
        self.assertEqual(len(errors), 1)
        self.assertIn("COPYING", errors[0])
        self.assertIn("The Rust Project Developers", errors[0])
        carried = notices(COPYING + "\n" + MIT, "siphasher 1.0.4")
        self.assertEqual(self.errors(carried, prepended=("siphasher",)), [])
        # One of the two holders is not enough for a crate with a prepend row.
        half = carried.replace("Copyright 2016-2026 Frank Denis.\n", "")
        self.assertIn("Frank Denis", self.errors(half, prepended=("siphasher",))[0])

    def test_interface_descriptions_need_their_own_notice(self) -> None:
        blur = "<protocol><copyright><![CDATA[\n  SPDX-FileCopyrightText: 2015 A Holder\n\n  SPDX-License-Identifier: LGPL-2.1-or-later\n]]></copyright></protocol>"
        shell = "<protocol><copyright>\n    Copyright © 2017 B Holder &lt;b@example.invalid&gt;\n\n    Permission is hereby granted\n</copyright></protocol>"
        self.crate("plasma", {"src/lib.rs": "", "p/blur.xml": blur, "p/shell.xml": shell, "p/plain.xml": "<protocol/>", "tests/other.xml": blur})
        listed = notices("Copyright 2015 The Crate\n" + MIT, "plasma 1.0.4")

        def section(spdx_id: str, text: str, crate: str = "plasma 1.0.4") -> str:
            return f"\n{SEP}\n{spdx_id}: {mod.EMBEDDED_TITLE}\n\nContained in:\n  * {crate}: p/\n\n{text}"

        lgpl = section("LGPL-2.1-or-later", "p/blur.xml:\n    SPDX-FileCopyrightText: 2015 A Holder\n")
        mit = section("MIT", "p/shell.xml:\n    Copyright © 2017 B Holder <b@example.invalid>\nWithout a notice:\np/plain.xml\n")
        self.assertEqual(mod.description_errors(listed + lgpl + mit, self.packages), [])
        for text, words in (
            (listed, ("p/blur.xml describes an interface, and no notice", "p/plain.xml describes", "p/shell.xml describes")),
            (listed + mit, ("p/blur.xml describes an interface, and no notice",)),
            (listed + lgpl + mit.replace("2017 B Holder", "2017 C Holder"), ("p/shell.xml names a holder that its notice does not carry: 'Copyright © 2017 B Holder",)),
            (listed + lgpl.replace("A Holder", "C Holder") + mit, ("p/blur.xml names a holder that its notice does not carry: 'SPDX-File",)),
            (listed + lgpl.replace("LGPL-2.1-or-later:", "MIT:") + mit, ("p/blur.xml is under LGPL-2.1-or-later, and its notice under MIT",)),
            (listed + lgpl.replace("plasma 1.0.4", "plasma 1.0.5") + mit, ("p/blur.xml describes an interface, and no notice",)),
        ):
            with self.subTest(words):
                errors = mod.description_errors(text, self.packages)
                self.assertEqual(len(errors), len(words), errors)
                for error, word in zip(errors, words):
                    self.assertIn(word, error)
        # A crate whose source is not known.
        unknown = notices("Copyright 2015 The Crate\n" + MIT, "plasma 1.0.4", "other 2.0.0")
        errors = mod.description_errors(unknown + lgpl + mit, self.packages)
        self.assertEqual(errors, ["other 2.0.0: not in cargo metadata, so its source cannot be read"])
        # A new version of the crate comes with one more file.
        self.crate("plasma", {"p/new.xml": shell})
        self.assertIn("p/new.xml describes an interface", mod.description_errors(listed + lgpl + mit, self.packages)[0])
        # A licence that is named in words only.
        self.crate("plasma", {"p/new.xml": "<!-- under the GNU Lesser General Public License -->"})
        new = section("MIT", "p/new.xml:\n")
        self.assertIn("names a General Public License", mod.description_errors(listed + lgpl + mit + new, self.packages)[0])

    def test_real_siphasher_row(self) -> None:
        licenses = REPO_ROOT / "packaging" / "licenses"
        self.assertIn(("siphasher", "1.0.4"), mod._tsv_keys(licenses / "vendored-notices.tsv", "prepend"))
        text = (licenses / "vendor/siphasher-1.0.4/COPYING").read_text(encoding="utf-8")
        self.assertEqual(
            mod.holder_lines(text),
            ["Copyright 2012-2016 The Rust Project Developers.", "Copyright 2016-2026 Frank Denis."],
        )

    def test_no_holder_anywhere_passes_only_through_the_audited_list(self) -> None:
        self.crate("plain", {"LICENSE-MIT": MIT, "src/lib.rs": "// Copyright 2020 Someone\n"})
        text = notices(MIT, "plain 1.0.4")
        errors = self.errors(text)
        self.assertEqual(len(errors), 1)
        self.assertIn("no-upstream-copyright.tsv", errors[0])
        self.assertEqual(self.errors(text, audited=("plain",)), [])

    def test_audited_entry_that_the_sweep_contradicts_fails(self) -> None:
        self.crate("wrong", {"NOTICE": "Copyright (c) 2020 Someone\n"})
        errors = self.errors(notices(MIT, "wrong 1.0.4"), audited=("wrong",))
        self.assertTrue(any("lists it, but NOTICE names a holder" in e for e in errors), errors)

    def test_crate_whose_text_names_a_holder_is_left_alone(self) -> None:
        self.crate("fine", {"AUTHORS": "A Person\n", "COPYING": COPYING})
        self.assertEqual(self.errors(notices("Copyright (c) 2020 Someone\n\n" + MIT, "fine 1.0.4")), [])

    def test_holder_in_any_section_of_the_crate_counts(self) -> None:
        self.crate("two", {"LICENSE-X": "Copyright 2020 Other\n"})
        text = notices(MIT, "two 1.0.4") + f"\n{SEP}\nISC (ISC)\n\nUsed by:\n  - two 1.0.4\n\nCopyright 2019 A\n"
        self.assertEqual(self.errors(text), [])

    def test_authors_file_and_nested_licence_directory(self) -> None:
        self.crate("listed", {"AUTHORS": "# The authors\nGoogle LLC\n"})
        self.assertIn("Google LLC", self.errors(notices(MIT, "listed 1.0.4"))[0])
        self.crate("nested", {"licenses/other/LICENSE": "Copyright 2020 Other\n"})
        self.assertIn("licenses/other/LICENSE", self.errors(notices(MIT, "nested 1.0.4"))[0])

    def test_files_that_are_no_notice(self) -> None:
        self.crate(
            "noise",
            {
                "LICENSE-APACHE": "Copyright [yyyy] [name of copyright owner]\n",
                "LICENSE-GPL": "Copyright (C) 2007 Free Software Foundation, Inc.\n",
                "LICENSE-MIT": "The above copyright notice and this permission notice\n",
                "src/license.rs": "// Copyright 2020 Someone\n",
                "tests/LICENSE": "Copyright 2020 Someone\n",
                "inner/Cargo.toml": "",
                "inner/LICENSE": "Copyright 2020 Someone\n",
            },
        )
        self.assertEqual(self.errors(notices(MIT, "noise 1.0.4"), audited=("noise",)), [])

    def test_git_crate_reads_the_directories_above_it(self) -> None:
        (self.root / "repo").mkdir()
        (self.root / "repo" / ".cargo-ok").write_text("")
        (self.root / "repo" / "COPYRIGHT").write_text("Copyright 2020 Someone\n", encoding="utf-8")
        (self.root / "NOTICE").write_text("Copyright 2020 Outside\n", encoding="utf-8")
        self.crate("repo/crates/member", {}, source="git+https://x.invalid/repo")
        errors = self.errors(notices(MIT, "member 1.0.4"))
        self.assertEqual(len(errors), 1)
        self.assertIn("Someone", errors[0])

    def test_crate_missing_from_metadata_fails(self) -> None:
        self.assertIn("not in cargo metadata", self.errors(notices(MIT, "gone 1.0.4"))[0])

    def test_command_line(self) -> None:
        self.crate("siphasher", {"COPYING": COPYING})
        metadata = self.root / "metadata.json"
        manifest = str(self.root / "siphasher" / "Cargo.toml")
        package = {"name": "siphasher", "version": "1.0.4", "manifest_path": manifest, "source": None}
        metadata.write_text(json.dumps({"packages": [package]}), encoding="utf-8")
        audited, vendored, out = (self.root / n for n in ("a.tsv", "v.tsv", "notices.txt"))
        audited.write_text("# none\n", encoding="utf-8")
        vendored.write_text("siphasher\t1.0.4\tMIT\tf\t0\tprepend\ts\n", encoding="utf-8")
        args = ["--metadata", str(metadata), "--audited", str(audited), "--vendored", str(vendored)]
        args += ["--root", "siphasher"]
        err = io.StringIO()
        out.write_text(notices(MIT, "siphasher 1.0.4"), encoding="utf-8")
        with redirect_stderr(err):
            self.assertEqual(mod.main([*args, str(out)]), 1)
        self.assertIn("ERROR: siphasher 1.0.4: COPYING", err.getvalue())
        out.write_text(notices(COPYING + MIT, "siphasher 1.0.4"), encoding="utf-8")
        self.assertEqual(mod.main([*args, str(out)]), 0)
        # A list that cannot be read, or that lacks the crate the build is made of.
        good = out.read_text(encoding="utf-8")
        for bad in ("", good.replace("Used by:", "Used in:"), good.replace(SEP, "-" * 80)):
            out.write_text(bad, encoding="utf-8")
            err = io.StringIO()
            with redirect_stderr(err):
                self.assertEqual(mod.main([*args, str(out)]), 1)
            self.assertIn("no crate could be read", err.getvalue())
        out.write_text(good, encoding="utf-8")
        err = io.StringIO()
        with redirect_stderr(err):
            self.assertEqual(mod.main([*args[:-2], str(out)]), 1)
        self.assertIn("quasar-client-core is not among the 1 crates", err.getvalue())


if __name__ == "__main__":
    unittest.main()
