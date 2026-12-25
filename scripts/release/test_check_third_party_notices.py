#!/usr/bin/env python3
"""Unit tests for scripts/release/check-third-party-notices.py."""
from __future__ import annotations

import hashlib
import importlib.util
import io
import sys
import tempfile
import unittest
from contextlib import redirect_stderr
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[2]
SCRIPT_PATH = REPO_ROOT / "scripts" / "release" / "check-third-party-notices.py"

spec = importlib.util.spec_from_file_location("check_third_party_notices", SCRIPT_PATH)
assert spec is not None and spec.loader is not None
mod = importlib.util.module_from_spec(spec)
# Registered before it runs: on Python 3.14 a @dataclass looks its module up in sys.modules.
sys.modules[spec.name] = mod
spec.loader.exec_module(mod)

SEP = "=" * 80


def _doc(*sections: str) -> str:
    header = (
        "Photon 0.6.0-alpha.2: third-party notices\n\n"
        "Licences in use:\nMIT License (MIT): 1 crate(s)\n"
    )
    footer = (
        f"\n{SEP}\nPhoton (MIT)\n\nMIT License\n\nCopyright (c) 2026 Photon contributors\n"
    )
    return header + "".join(f"\n{SEP}\n{s}" for s in sections) + footer


class CheckThirdPartyNoticesTest(unittest.TestCase):
    def test_clean_notices_pass(self) -> None:
        doc = _doc(
            "MIT License (MIT)\n\nUsed by:\n"
            "  - chrono 0.4.45 <https://github.com/chronotope/chrono>\n\n"
            "The MIT License (MIT)\n\nCopyright (c) 2014, Kang Seonghoon.\n\n"
            "Permission is hereby granted, free of charge...\n",
            "MIT License (MIT)\n\nUsed by:\n"
            "  - simd-adler32 0.3.10 <https://github.com/mcountryman/simd-adler32>\n\n"
            "MIT License\n\nCopyright (c) [2021] [Marvin Countryman]\n\n"
            "Permission is hereby granted, free of charge...\n",
        )
        self.assertEqual(mod.find_placeholders(doc), [])

    def test_mit_placeholder_fails_and_names_crates(self) -> None:
        doc = _doc(
            "MIT License (MIT)\n\nUsed by:\n"
            "  - chrono 0.4.45 <https://github.com/chronotope/chrono>\n"
            "  - taffy 0.15.1 <https://github.com/DioxusLabs/taffy>\n\n"
            "MIT License\n\nCopyright (c) <year> <copyright holders>\n\n"
            "Permission is hereby granted, free of charge...\n",
        )
        with tempfile.TemporaryDirectory() as tmp:
            p = Path(tmp) / "THIRD-PARTY-NOTICES.txt"
            p.write_text(doc, encoding="utf-8")
            code, errors = mod.check_file(p)
        self.assertEqual(code, 1)
        joined = "\n".join(errors)
        self.assertIn("chrono 0.4.45", joined)
        self.assertIn("taffy 0.15.1", joined)
        self.assertIn("<copyright holders>", joined)

    def test_isc_and_bsd_owner_placeholders_fail_and_name_crates(self) -> None:
        doc = _doc(
            "ISC License (ISC)\n\nUsed by:\n"
            "  - math-delaunay 0.5.4 <https://github.com/pierreaubert/math-audio>\n\n"
            "ISC License\n\nCopyright <year> <owner> \n\n"
            "Permission to use, copy, modify...\n",
            'BSD 3-Clause "New" or "Revised" License (BSD-3-Clause)\n\nUsed by:\n'
            "  - sha1_smol 1.0.1 <https://github.com/mitsuhiko/sha1-smol>\n\n"
            "Copyright (c) <year> <owner>. \n\n"
            "Redistribution and use in source and binary forms...\n",
        )
        findings = mod.find_placeholders(doc)
        self.assertEqual(len(findings), 2)
        self.assertEqual(findings[0]["crates"], ["math-delaunay 0.5.4"])
        self.assertEqual(findings[1]["crates"], ["sha1_smol 1.0.1"])

    def test_0bsd_fallback_placeholder_fails(self) -> None:
        doc = _doc(
            "BSD Zero Clause License (0BSD)\n\nUsed by:\n"
            "  - example-0bsd 0.1.0 <https://example.invalid/example-0bsd>\n\n"
            "Copyright (C) YEAR by AUTHOR EMAIL\n\n"
            "Permission to use, copy, modify, and/or distribute this software...\n",
        )
        findings = mod.find_placeholders(doc)
        self.assertEqual(len(findings), 1)
        self.assertEqual(findings[0]["crates"], ["example-0bsd 0.1.0"])
        self.assertIn("Copyright (C) YEAR by AUTHOR EMAIL", findings[0]["placeholders"])

    def test_curly_braced_yyyy_and_owner_fail_outside_apache_appendix(self) -> None:
        doc = _doc(
            "Apache License 2.0 (Apache-2.0)\n\nUsed by:\n"
            "  - bad-apache 0.1.0 <https://example.invalid/bad-apache>\n\n"
            "Copyright {yyyy} {name of copyright owner}\n\n"
            "Apache License\nVersion 2.0, January 2004\n\n"
            "END OF TERMS AND CONDITIONS\n",
            "MIT License (MIT)\n\nUsed by:\n"
            "  - bad-mit 0.2.0 <https://example.invalid/bad-mit>\n\n"
            "MIT License\n\nCopyright {yyyy} {name of copyright owner}\n\n"
            "Permission is hereby granted...\n",
        )
        findings = mod.find_placeholders(doc)
        self.assertEqual(len(findings), 2)
        self.assertEqual(findings[0]["crates"], ["bad-apache 0.1.0"])
        self.assertIn("{yyyy}", findings[0]["placeholders"])
        self.assertIn("{name of copyright owner}", findings[0]["placeholders"])
        self.assertEqual(findings[1]["crates"], ["bad-mit 0.2.0"])
        self.assertIn("{yyyy}", findings[1]["placeholders"])
        self.assertIn("{name of copyright owner}", findings[1]["placeholders"])

    def test_apache_standard_appendix_does_not_false_positive(self) -> None:
        doc = _doc(
            "Apache License 2.0 (Apache-2.0)\n\nUsed by:\n"
            "  - ryu 1.0.23 <https://github.com/dtolnay/ryu>\n\n"
            "Apache License\nVersion 2.0, January 2004\n\n"
            "END OF TERMS AND CONDITIONS\n\n"
            "APPENDIX: How to apply the Apache License to your work.\n"
            "Copyright [yyyy] [name of copyright owner]\n"
            "Copyright {yyyy} {name of copyright owner}\n",
        )
        self.assertEqual(mod.find_placeholders(doc), [])

    def test_octets_bsd2_disclaimer_does_not_false_positive(self) -> None:
        doc = _doc(
            'BSD 2-Clause "Simplified" License (BSD-2-Clause)\n\nUsed by:\n'
            "  - octets 0.3.7 <https://github.com/cloudflare/quiche>\n\n"
            "Copyright (C) 2018-2019, Cloudflare, Inc.\nAll rights reserved.\n\n"
            "IN NO EVENT SHALL <COPYRIGHT HOLDER> BE LIABLE FOR ANY\n",
        )
        self.assertEqual(mod.find_placeholders(doc), [])

    def test_strip_audited_only_handles_exact_locked_crates_and_adds_authors_line(self) -> None:
        doc = _doc(
            "MIT License (MIT)\n\nUsed by:\n"
            "  - seahash 4.1.0 <https://gitlab.redox-os.org/redox-os/seahash>\n"
            "  - unclarified 0.1.0 <https://example.invalid/unclarified>\n\n"
            "MIT License\n\nCopyright (c) <year> <copyright holders>\n\n"
            "Permission is hereby granted, free of charge...\n",
        )
        audited = {
            ("seahash", "4.1.0", "MIT"): "ticki <ticki@users.noreply.github.com>, Tom Almeida <tom@tommoa.me>"
        }
        stripped, warnings = mod.strip_audited_placeholders(doc, audited)

        self.assertEqual(warnings, [])
        findings = mod.find_placeholders(stripped)
        self.assertEqual(len(findings), 1)
        self.assertEqual(findings[0]["crates"], ["unclarified 0.1.0"])
        self.assertIn("  - seahash 4.1.0", stripped)
        self.assertIn(
            "Authors per Cargo.toml (upstream ships no copyright notice): "
            "ticki <ticki@users.noreply.github.com>, Tom Almeida <tom@tommoa.me>",
            stripped,
        )
        # Ensure the seahash section does not invent a "Copyright" line.
        seahash_sec = [s for s in stripped.split(mod.SECTION_SEP) if "seahash 4.1.0" in s][0]
        self.assertNotIn("Copyright", seahash_sec)

    def test_strip_audited_rejects_bumped_version_and_warns_unmatched(self) -> None:
        doc = _doc(
            "MIT License (MIT)\n\nUsed by:\n"
            "  - seahash 4.2.0 <https://gitlab.redox-os.org/redox-os/seahash>\n\n"
            "MIT License\n\nCopyright (c) <year> <copyright holders>\n\n"
            "Permission is hereby granted, free of charge...\n",
        )
        audited = {("seahash", "4.1.0", "MIT"): "ticki"}
        stripped, warnings = mod.strip_audited_placeholders(doc, audited)
        findings = mod.find_placeholders(stripped)
        self.assertEqual(len(findings), 1)
        self.assertEqual(findings[0]["crates"], ["seahash 4.2.0"])
        self.assertEqual(len(warnings), 1)
        self.assertIn("seahash 4.1.0", warnings[0])

    def test_strip_audited_all_matched_passes_check(self) -> None:
        doc = _doc(
            "ISC License (ISC)\n\nUsed by:\n"
            "  - math-delaunay 0.5.4 <https://github.com/pierreaubert/math-audio>\n\n"
            "ISC License\n\nCopyright <year> <owner> \n\n"
            "Permission to use, copy, modify...\n",
        )
        audited = {("math-delaunay", "0.5.4", "ISC"): "Pierre F. Aubert pierre@spinorama.org"}
        stripped, warnings = mod.strip_audited_placeholders(doc, audited)
        self.assertEqual(warnings, [])
        self.assertEqual(mod.find_placeholders(stripped), [])
        self.assertIn(
            "ISC License\n\n"
            "Authors per Cargo.toml (upstream ships no copyright notice): "
            "Pierre F. Aubert pierre@spinorama.org\n\n"
            "Permission to use, copy, modify...",
            stripped,
        )
        self.assertNotIn("<owner>", stripped)

    def test_vendored_per_version_replace_and_prepend_and_unmatched_warning(self) -> None:
        doc = _doc(
            "MIT License (MIT)\n\nUsed by:\n"
            "  - objc2 0.5.3 <https://github.com/madsmtm/objc2>\n"
            "  - objc2 0.6.5 <https://github.com/madsmtm/objc2>\n"
            "  - zune-inflate 0.2.54\n\n"
            "MIT License\n\nCopyright (c) <year> <copyright holders>\n\n"
            "Permission is hereby granted, free of charge...\n",
        )
        vendored = {
            ("objc2", "0.5.3", "MIT"): mod.VendoredNotice(
                text="MIT License\n\nCopyright (c) Steven Sheldon\n\nPermission is hereby granted...\n",
                mode="replace",
                rel_path="vendor/objc2-0.5.3/LICENSE.txt",
                sha256="0" * 64,
                source="test",
            ),
            ("objc2", "0.6.5", "MIT"): mod.VendoredNotice(
                text="Copyright 2026 Mads Marquart\n\nPermission is hereby granted...\n",
                mode="replace",
                rel_path="vendor/objc2-0.6.5/LICENSE-MIT.txt",
                sha256="1" * 64,
                source="test",
            ),
            ("zune-inflate", "0.2.54", "MIT"): mod.VendoredNotice(
                text="// Copyright (c) 2022 zune-image developers\n",
                mode="prepend",
                rel_path="vendor/zune-inflate-0.2.54/LICENSE.md",
                sha256="2" * 64,
                source="test",
            ),
            ("zune-inflate", "0.2.40", "MIT"): mod.VendoredNotice(
                text="Copyright 2025 Nobody\n",
                mode="replace",
                rel_path="vendor/zune-inflate-0.2.40/LICENSE",
                sha256="3" * 64,
                source="test",
            ),
        }
        updated, warnings = mod.apply_post_process(doc, vendored=vendored)
        self.assertEqual(mod.find_placeholders(updated), [])
        self.assertEqual(len(warnings), 1)
        self.assertIn("zune-inflate 0.2.40", warnings[0])
        self.assertIn("this output has zune-inflate 0.2.54", warnings[0])

        secs = updated.split(mod.SECTION_SEP)
        s053 = [s for s in secs if "objc2 0.5.3" in s][0]
        s065 = [s for s in secs if "objc2 0.6.5" in s][0]
        szune = [s for s in secs if "zune-inflate 0.2.54" in s][0]
        self.assertIn("Copyright (c) Steven Sheldon", s053)
        self.assertNotIn("Mads Marquart", s053)
        self.assertIn("Copyright 2026 Mads Marquart", s065)
        self.assertNotIn("Steven Sheldon", s065)
        self.assertIn("// Copyright (c) 2022 zune-image developers", szune)
        self.assertIn("Permission is hereby granted, free of charge...", szune)

    def test_unmatched_rows_warn_on_cli_without_failing(self) -> None:
        doc = _doc(
            "MIT License (MIT)\n\nUsed by:\n"
            "  - block 0.1.6 <http://github.com/SSheldon/rust-block>\n\n"
            "MIT License\n\nCopyright (c) <year> <copyright holders>\n\n"
            "Permission is hereby granted...\n",
        )
        with tempfile.TemporaryDirectory() as tmp:
            tmp_dir = Path(tmp)
            notices = tmp_dir / "THIRD-PARTY-NOTICES.txt"
            notices.write_text(doc, encoding="utf-8")

            vfile = tmp_dir / "vendor" / "unused-1.0.0" / "LICENSE"
            vfile.parent.mkdir(parents=True)
            vdata = b"Copyright 2025 Unused\n"
            vfile.write_bytes(vdata)
            vsha = hashlib.sha256(vdata).hexdigest()

            vtsv = tmp_dir / "vendored.tsv"
            vtsv.write_text(
                f"unused\t1.0.0\tMIT\tvendor/unused-1.0.0/LICENSE\t{vsha}\treplace\ttest\n",
                encoding="utf-8",
            )
            atsv = tmp_dir / "audited.tsv"
            atsv.write_text(
                "block\t0.1.6\tMIT\tSteven Sheldon\tno notice\n"
                "block\t0.1.5\tMIT\tSteven Sheldon\tno notice\n",
                encoding="utf-8",
            )

            buf = io.StringIO()
            with redirect_stderr(buf):
                rc = mod.main(
                    ["--vendor-manifest", str(vtsv), "--strip-audited", str(atsv), str(notices)]
                )
            self.assertEqual(rc, 0)
            stderr = buf.getvalue()
            # A row for a crate absent from this output belongs to the other graph: no warning.
            self.assertNotIn("unused 1.0.0", stderr)
            # A row for a crate present at another version is a bump: warned.
            self.assertIn("WARNING: no-upstream-copyright row (block 0.1.5, MIT) matched no locked crate", stderr)
            self.assertEqual(mod.check_file(notices)[0], 0)

    def test_unparsed_used_by_line_raises(self) -> None:
        doc = _doc(
            "MIT License (MIT)\n\nUsed by:\n"
            "  - block 0.1.6 <http://github.com/SSheldon/rust-block>\n"
            "  - not-a-crate-line\n\n"
            "MIT License\n\nCopyright (c) <year> <copyright holders>\n",
        )
        with self.assertRaises(ValueError):
            mod.apply_post_process(doc, audited={("block", "0.1.6", "MIT"): "Steven Sheldon"})

    def test_vendored_sha256_mismatch_raises(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            tmp_dir = Path(tmp)
            vfile = tmp_dir / "vendor" / "foo-1.0.0" / "LICENSE"
            vfile.parent.mkdir(parents=True)
            vfile.write_bytes(b"real content\n")
            vtsv = tmp_dir / "vendored.tsv"
            vtsv.write_text(
                f"foo\t1.0.0\tMIT\tvendor/foo-1.0.0/LICENSE\t{'0' * 64}\treplace\ttest\n",
                encoding="utf-8",
            )
            with self.assertRaises(ValueError):
                mod.load_vendored_tsv(vtsv)

    def test_missing_embedded_and_zed_notices_fail(self) -> None:
        """The file check covers what embedded_notices.py adds, for the native and the web build."""
        apache = "Apache License\nVersion 2.0, January 2004\n\nEND OF TERMS AND CONDITIONS\n"
        fork = "<https://github.com/pierreaubert/sotf-3rdparties>"
        native = ["sotf-gpui-toolkit-gpui 0.2.4", "sotf-gpui-toolkit-gpui-wgpu 0.1.3"]
        rows = mod.embedded_notices.load_rows(
            REPO_ROOT / "packaging" / "licenses" / "embedded-notices.tsv"
        )
        for crates in (native, [*native, "sotf-gpui-toolkit-gpui-web 0.1.1"]):
            old = _doc(
                "Apache License 2.0 (Apache-2.0)\n\nUsed by:\n"
                + "".join(f"  - {c} {fork}\n" for c in crates)
                + f"\n{apache}",
                "ISC License (ISC)\n\nUsed by:\n  - gpui-ui-kit 0.11.1\n\n"
                "Copyright 2025-2025 Pierre F. Aubert\n",
            )
            code, errors = self._check(old)
            self.assertEqual(code, 1)
            joined = "\n".join(errors)
            for expected in (*crates, "Zed Industries", "Microsoft Corporation", "Jakub Antalik"):
                self.assertIn(expected, joined)

            code, errors = self._check(mod.embedded_notices.apply_rows(old, rows))
            # gpui-web has no row: its own licence file is right, so a bare text is a new fault.
            self.assertEqual(code, 1 if len(crates) == 3 else 0, errors)
            self.assertEqual(len(errors), len(crates) - 2)

    def test_crate_without_copyright_line_needs_its_authors(self) -> None:
        doc = _doc(
            "MIT License (MIT)\n\nUsed by:\n"
            "  - wasm_thread 0.3.3 <https://github.com/chemicstry/wasm_thread>\n"
            "  - anyhow 1.0.104 <https://github.com/dtolnay/anyhow>\n\n"
            "Permission is hereby granted, free of charge, to any\n",
        )
        code, errors = self._check(doc)
        self.assertEqual(code, 1)
        self.assertIn("wasm_thread 0.3.3", errors[0])
        self.assertNotIn("anyhow", "\n".join(errors))

        audited = mod.load_audited_tsv(
            REPO_ROOT / "packaging" / "licenses" / "no-upstream-copyright.tsv"
        )
        labelled, warnings = mod.apply_post_process(doc, audited=audited)
        self.assertEqual(warnings, [])
        self.assertEqual(self._check(self._with_embedded(labelled)), (0, []))
        self.assertIn(
            "  - wasm_thread 0.3.3 <https://github.com/chemicstry/wasm_thread>\n\n"
            "Authors per Cargo.toml (upstream ships no copyright notice): "
            "Jurgis Balciunas <chemicstry@gmail.com>\n\n"
            "Permission is hereby granted, free of charge, to any\n",
            labelled,
        )
        # The crate it shared the text with keeps it as it was.
        self.assertIn("  - anyhow 1.0.104 <https://github.com/dtolnay/anyhow>\n\nPermission", labelled)
        self.assertNotIn("Copyright", labelled.split(mod.SECTION_SEP)[1])

    def test_audited_crate_that_gained_a_copyright_line_is_left_alone(self) -> None:
        doc = _doc(
            "MIT License (MIT)\n\nUsed by:\n  - wasm_thread 0.3.3\n\n"
            "Copyright (c) 2020 Someone\n\nPermission is hereby granted...\n",
        )
        labelled, _ = mod.apply_post_process(doc, audited={("wasm_thread", "0.3.3", "MIT"): "A"})
        self.assertEqual(labelled, doc)
        self.assertEqual(self._check(self._with_embedded(doc)), (0, []))

    def _with_embedded(self, doc: str) -> str:
        """wasm_thread also has code of the Rust standard library, whose notice is a row of its own."""
        tsv = REPO_ROOT / "packaging" / "licenses" / "embedded-notices.tsv"
        return mod.embedded_notices.apply_rows(doc, mod.embedded_notices.load_rows(tsv))

    def _check(self, doc: str) -> tuple[int, list[str]]:
        with tempfile.TemporaryDirectory() as tmp:
            notices = Path(tmp) / "THIRD-PARTY-NOTICES.txt"
            notices.write_text(doc, encoding="utf-8")
            return mod.check_file(notices)

    def test_real_manifests_load_and_verify_sha256(self) -> None:
        licenses_dir = REPO_ROOT / "packaging" / "licenses"
        audited = mod.load_audited_tsv(licenses_dir / "no-upstream-copyright.tsv")
        self.assertLessEqual(
            {
                ("block", "0.1.6", "MIT"),
                ("math-delaunay", "0.5.4", "ISC"),
                ("seahash", "4.1.0", "MIT"),
                ("wasm_thread", "0.3.3", "MIT"),
            },
            set(audited.keys()),
        )
        vendored = mod.load_vendored_tsv(licenses_dir / "vendored-notices.tsv")
        self.assertEqual(len(vendored), 64)
        # Two rows of one crate: its AUTHORS above its licence text.
        accesskit = vendored[("accesskit", "0.25.2", "MIT")]
        self.assertEqual(accesskit.mode, "replace")
        self.assertLess(
            accesskit.text.index("Arnold Loubriat"), accesskit.text.index("Permission is hereby")
        )
        self.assertIn(("objc2", "0.5.3", "MIT"), vendored)
        self.assertIn(("objc2", "0.6.5", "MIT"), vendored)
        self.assertIn(("objc2-foundation", "0.2.2", "MIT"), vendored)
        self.assertIn(("objc2-app-kit", "0.2.2", "MIT"), vendored)
        self.assertIn(("zune-inflate", "0.2.54", "MIT"), vendored)
        self.assertIn(("asn1-rs-impl", "0.2.0", "MIT"), vendored)
        self.assertIn("Steven Sheldon", vendored[("objc2", "0.5.3", "MIT")].text)
        self.assertIn("Steven Sheldon", vendored[("objc2-foundation", "0.2.2", "MIT")].text)
        self.assertIn("Steven Sheldon", vendored[("objc2-app-kit", "0.2.2", "MIT")].text)
        self.assertIn("Mads Marquart", vendored[("objc2", "0.6.5", "MIT")].text)
        self.assertIn("zune-image developers", vendored[("zune-inflate", "0.2.54", "MIT")].text)
        self.assertIn("Pierre Chifflier", vendored[("asn1-rs-impl", "0.2.0", "MIT")].text)


if __name__ == "__main__":
    unittest.main()
