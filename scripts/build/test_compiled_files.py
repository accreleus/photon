#!/usr/bin/env python3
"""Tests for scripts/build/compiled_files.py on made-up builds: nothing is compiled."""
from __future__ import annotations

import contextlib
import io
import sys
import tarfile
import tempfile
import unittest
from pathlib import Path
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parent))

import compiled_files as mod  # noqa: E402

LGPL = "/* This file is free software: you can redistribute it and/or modify\n   it under the terms of the GNU Lesser General Public License as\n   published by the Free Software Foundation.  */\n"
LIBRARY = "/* under the terms of the GNU Library\n * General Public License */\n"
GPL = "/* This program is free software: you can redistribute it and/or modify\n   it under the terms of the GNU General Public\n   License as published by the Free Software Foundation; either version 3.  */\n"
BISON = GPL + "/* As a special exception, you may create a larger work that contains\n   part or all of the Bison parser skeleton and distribute that work\n   under terms of your choice, so long as that work isn't itself a\n   parser generator.  */\n"
DUAL = "/* under the terms of the GNU General Public License or the GNU Lesser General Public License */\n"


class LicenceTest(unittest.TestCase):
    def test_headers(self) -> None:
        for text, want in ((LGPL, "LGPL"), (LIBRARY, "LGPL"), (GPL, "GPL"), (BISON, "GPL, Bison exception"), ("int x;\n", "none"),
                           ("/* Copyright 2001 A Holder */\n", "-"), ("// SPDX-License-Identifier: MIT\n", "-"),
                           # Named beside the LGPL it is still named: a person has to look.
                           (DUAL, "GPL"),
                           ("/* SPDX-License-Identifier: GPL-2.0-or-later */", "GPL"), ("// SPDX: AGPL-3.0-only", "GPL"),
                           ("/* SPDX-License-Identifier: LGPL-2.1-or-later */", "LGPL"),
                           ("/* SPDX-License-Identifier: LGPL-2.1-or-later OR GPL-3.0-only */", "GPL"),
                           ("/* Licensed under GPLv2. */", "GPL"), ("/* This is GPLv3+ code */", "GPL"), ("/* under the GNU GPL */", "GPL"),
                           ("/* GPL version 3 */", "GPL"), ("/* GPL, version 2 */", "GPL"), ("/* GPL v2 */", "GPL"), ("/* the GNU AGPL */", "GPL"),
                           ("dnl under the GNU General\ndnl Public License\n", "GPL"), ('puts ("GNU General Public "\n  "License");', "GPL"),
                           ("/* LGPLv2.1 */", "LGPL"), ("/* the GNU LGPL, version 3 */", "LGPL"), ("/* the GNU Lesser GPL */", "LGPL"),
                           # A word that only ends so, and a comment on another file.
                           ("void gplugin_a_func (void);", "none"), ("#if GNULIB_GETCWD\n/* Favor GPL getcwd.c if both */", "none"),
                           # Another program's exception is not Bison's.
                           (GPL + "/* As a special exception, you may link this library */", "GPL")):
            with self.subTest(text[:60], want=want):
                self.assertEqual(mod.licence(text), want)

    def test_only_the_header_counts(self) -> None:
        self.assertEqual(mod.licence("x" * mod.HEADER + GPL), "none")


class ListTest(unittest.TestCase):
    def setUp(self) -> None:
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.tmp = Path(folder.name).resolve()
        self.source, self.sdk = self.tmp / "lib-1.0", self.tmp / "MacOSX.sdk"
        self.write(self.source / "a.c", LGPL)
        self.write(self.source / "sub/b c.h", LGPL)
        self.archive = self.tmp / "lib-1.0.tar.gz"
        with tarfile.open(self.archive, "w:gz") as tar:
            tar.add(self.source, "lib-1.0")
        self.write(self.sdk / "usr/include/stdio.h", "/* Apple */\n")
        self.write(self.source / "config.h", "#define X 1\n")

    @staticmethod
    def write(path: Path, text: str) -> None:
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text)

    def automake(self, *more: str, target: str = "a.lo a.o") -> None:
        """A build in the source folder: one object, libtool's two forms of it, and an entry."""
        self.write(self.source / "a.lo", "# libtool\n")
        self.write(self.source / "a.o", "")
        self.write(self.source / ".libs/a.o", "")
        files = " \\\n ".join(["a.c", "config.h", "sub/b\\ c.h", str(self.sdk / "usr/include/stdio.h"), *more])
        self.write(self.source / ".deps/a.Plo", f"{target}: {files}\n\nsub/b\\ c.h:\n")
        self.write(self.source / ".deps/unused.Plo", "# dummy\n")

    def run_it(self, *more: str) -> tuple[int, str, list[list[str]]]:
        out, text = self.tmp / "list.tsv", io.StringIO()
        out.unlink(missing_ok=True)
        arguments = [str(self.source), "--archive", str(self.archive), "--out", str(out), *more]
        if "--build" not in more:
            arguments += ["--build", str(self.source)]
        with mock.patch.object(mod, "system_folders", lambda: [self.sdk]), contextlib.redirect_stdout(text), contextlib.redirect_stderr(text):
            status = mod.main(arguments)
        lines = out.read_text().splitlines()[1:] if out.exists() else []
        return status, text.getvalue(), [line.split("\t") for line in lines]

    def test_automake(self) -> None:
        self.automake()
        status, text, rows = self.run_it()
        self.assertEqual(status, 0, text)
        self.assertEqual([(r[0], r[1], r[3]) for r in rows], [
            ("made", "config.h", "none"), ("source", "a.c", "LGPL"), ("source", "sub/b c.h", "LGPL"), ("system", "usr/include/stdio.h", "none")])
        self.assertIn("1 objects, compiled from 2 source, 1 made, 0 package, 1 system files", text)
        self.assertIn("1 of these that are not of the system say nothing on a licence or a copyright: config.h (made)", text)
        self.assertNotIn(str(self.tmp), "".join(sum(rows, [])))
        self.write(self.source / "config.h", "/* Copyright 2001 A Holder */\n")
        self.assertNotIn("say nothing", self.run_it()[1])

    def test_a_file_that_the_build_changed_is_made(self) -> None:
        self.automake()
        self.write(self.source / "a.c", LGPL + "changed\n")
        self.assertIn(["made", "a.c"], [r[:2] for r in self.run_it()[2]])

    def test_dependency_files_beside_the_objects(self) -> None:
        # As in gettext's intl/: Automake's file is there and empty, and -MD wrote one for each of the two objects.
        self.automake()
        (self.source / ".deps/a.Plo").write_text("")
        self.assertIn("1 of 1 object files without an entry", self.run_it()[1])
        self.write(self.source / "a.d", "a.o: a.c\n")
        self.write(self.source / ".libs/a.d", ".libs/a.o: a.c \\\n  pic.h\n")
        self.write(self.source / "pic.h", LGPL)
        status, text, rows = self.run_it()
        self.assertEqual((status, [r[1] for r in rows]), (0, ["pic.h", "a.c"]), text)
        self.write(self.source / "pic.h", GPL)
        self.assertEqual(self.run_it()[0], 1)

    def test_an_object_in_a_folder_below_the_one_that_is_compiled_in(self) -> None:
        self.automake()
        for name in ("gl/thread/lock.lo", "gl/thread/lock.o", "gl/thread/.libs/lock.o"):
            self.write(self.source / name, "")
        self.write(self.source / "gl/lock.c", LGPL)
        self.write(self.source / "gl/thread/.deps/lock.Plo", "thread/lock.lo: lock.c ../config.h\n")
        status, text, rows = self.run_it()
        self.assertEqual(status, 0, text)
        self.assertIn(["made", "gl/lock.c"], [r[:2] for r in rows])
        (self.source / "gl/thread/lock.lo").unlink()
        self.assertIn("gl/thread/.deps/lock.Plo is for thread/lock.lo, which is not there", self.run_it()[1])

    def test_a_gpl_file_is_refused_and_listed(self) -> None:
        self.write(self.source / "alloca.h", GPL)
        self.automake("alloca.h")
        status, text, rows = self.run_it()
        self.assertEqual(status, 1)
        self.assertIn("its header is the GPL's: alloca.h (made)", text)
        self.assertIn(["made", "alloca.h"], [r[:2] for r in rows])

    def test_bisons_skeleton_passes_only_by_name_and_words(self) -> None:
        self.write(self.source / "plural.c", BISON)
        self.automake("plural.c")
        status, text, _ = self.run_it("--bison-skeleton", "plural.c")
        self.assertEqual(status, 0, text)
        self.assertIn("plural.c: a parser that Bison wrote", text)
        # The words alone are not enough, nor is another file's name.
        self.assertEqual(self.run_it()[0], 1)
        self.assertEqual(self.run_it("--bison-skeleton", "a.c")[0], 1)
        # And the name alone is not enough.
        self.write(self.source / "plural.c", GPL)
        status, text, _ = self.run_it("--bison-skeleton", "plural.c")
        self.assertEqual(status, 1)
        self.assertIn("its header is the GPL's: plural.c", text)

    def test_a_named_skeleton_that_is_not_read_is_refused(self) -> None:
        self.automake()
        status, text, _ = self.run_it("--bison-skeleton", "plural.c")
        self.assertEqual(status, 1)
        self.assertIn("plural.c (named as a parser of Bison, and is none)", text)

    def test_a_gpl_header_of_the_system_is_only_listed(self) -> None:
        self.write(self.sdk / "usr/include/other.h", GPL)
        self.automake(str(self.sdk / "usr/include/other.h"))
        status, _, rows = self.run_it()
        self.assertEqual(status, 0)
        self.assertIn(["system", "usr/include/other.h"], [r[:2] for r in rows if r[3] == "GPL"])

    def test_nothing_passes_without_an_entry(self) -> None:
        status, text, _ = self.run_it()
        self.assertEqual((status, "0 of 0 object files" in text), (1, True), text)
        self.automake()
        self.write(self.source / "gl/.libs/other.o", "")
        self.write(self.source / "gl/other.lo", "")
        status, text, _ = self.run_it()
        self.assertEqual(status, 1)
        self.assertIn("1 of 2 object files without an entry", text)

    def test_a_missing_or_unknown_file_is_refused(self) -> None:
        self.automake("gone.h")
        self.assertEqual(self.run_it()[0], 1)
        self.write(self.tmp / "elsewhere.h", "")
        self.automake(str(self.tmp / "elsewhere.h"))
        status, text, _ = self.run_it()
        self.assertEqual(status, 1)
        self.assertIn("is in no place that is known", text)

    def test_ninja(self) -> None:
        build = self.source / "_build"
        self.write(build / "stun/x.p/a.c.o", "")
        deps = self.tmp / "deps"
        entry = f"stun/x.p/a.c.o: #deps 3, deps mtime 17 (VALID)\n    ../a.c\n    ../config.h\n    {self.sdk}/usr/include/stdio.h\n\n"
        deps.write_text(entry)
        status, text, rows = self.run_it("--build", str(build), "--ninja", str(deps))
        self.assertEqual(status, 0, text)
        self.assertEqual([r[:2] for r in rows], [["made", "config.h"], ["source", "a.c"], ["system", "usr/include/stdio.h"]])
        for bad in (entry.replace("VALID", "STALE"), "", "what is this\n" + entry):
            deps.write_text(bad)
            self.assertEqual(self.run_it("--build", str(build), "--ninja", str(deps))[0], 1, bad[:40])

    def test_a_header_of_a_homebrew_package(self) -> None:
        with mock.patch.object(Path, "read_bytes", lambda _: b"x"):
            path = Path("/opt/homebrew/Cellar/openssl@4/4.1.1/include/openssl/hmac.h")
            self.assertEqual(mod.row(path, self.source, {}, [self.sdk])[:2], ("package openssl@4", "include/openssl/hmac.h"))


if __name__ == "__main__":
    unittest.main()
