#!/usr/bin/env python3
"""Unit tests for scripts/release/check-third-party-notices.py."""
from __future__ import annotations

import importlib.util
import tempfile
import unittest
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[2]
SCRIPT_PATH = REPO_ROOT / "scripts" / "release" / "check-third-party-notices.py"

spec = importlib.util.spec_from_file_location("check_third_party_notices", SCRIPT_PATH)
assert spec is not None and spec.loader is not None
mod = importlib.util.module_from_spec(spec)
spec.loader.exec_module(mod)

SEP = "=" * 80


def _doc(*sections: str) -> str:
    header = "Photon 0.6.0-alpha.2: third-party notices\n\nLicences in use:\nMIT License (MIT): 1 crate(s)\n"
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

    def test_apache_standard_appendix_does_not_false_positive(self) -> None:
        doc = _doc(
            "Apache License 2.0 (Apache-2.0)\n\nUsed by:\n"
            "  - ryu 1.0.23 <https://github.com/dtolnay/ryu>\n\n"
            "Apache License\nVersion 2.0, January 2004\n\n"
            "END OF TERMS AND CONDITIONS\n\n"
            "APPENDIX: How to apply the Apache License to your work.\n"
            "Copyright [yyyy] [name of copyright owner]\n",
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

    def test_strip_audited_only_strips_exact_locked_crates(self) -> None:
        doc = _doc(
            "MIT License (MIT)\n\nUsed by:\n"
            "  - seahash 4.1.0 <https://gitlab.redox-os.org/redox-os/seahash>\n"
            "  - unclarified 0.1.0 <https://example.invalid/unclarified>\n\n"
            "MIT License\n\nCopyright (c) <year> <copyright holders>\n\n"
            "Permission is hereby granted, free of charge...\n",
        )
        audited = {("seahash", "4.1.0", "MIT")}
        stripped = mod.strip_audited_placeholders(doc, audited)

        # Unaudited crate stays flagged; audited crate no longer has the placeholder line.
        findings = mod.find_placeholders(stripped)
        self.assertEqual(len(findings), 1)
        self.assertEqual(findings[0]["crates"], ["unclarified 0.1.0"])
        self.assertIn("  - seahash 4.1.0", stripped)
        self.assertIn("Permission is hereby granted, free of charge...", stripped)

    def test_strip_audited_rejects_bumped_version(self) -> None:
        doc = _doc(
            "MIT License (MIT)\n\nUsed by:\n"
            "  - seahash 4.2.0 <https://gitlab.redox-os.org/redox-os/seahash>\n\n"
            "MIT License\n\nCopyright (c) <year> <copyright holders>\n\n"
            "Permission is hereby granted, free of charge...\n",
        )
        audited = {("seahash", "4.1.0", "MIT")}
        stripped = mod.strip_audited_placeholders(doc, audited)
        findings = mod.find_placeholders(stripped)
        self.assertEqual(len(findings), 1)
        self.assertEqual(findings[0]["crates"], ["seahash 4.2.0"])

    def test_strip_audited_all_matched_passes_check(self) -> None:
        doc = _doc(
            "ISC License (ISC)\n\nUsed by:\n"
            "  - math-delaunay 0.5.4 <https://github.com/pierreaubert/math-audio>\n\n"
            "ISC License\n\nCopyright <year> <owner> \n\n"
            "Permission to use, copy, modify...\n",
        )
        audited = {("math-delaunay", "0.5.4", "ISC")}
        stripped = mod.strip_audited_placeholders(doc, audited)
        self.assertEqual(mod.find_placeholders(stripped), [])
        self.assertIn("ISC License\n\nPermission to use, copy, modify...", stripped)
        self.assertNotIn("<owner>", stripped)

    def test_real_tsv_loads(self) -> None:
        tsv = REPO_ROOT / "packaging" / "licenses" / "no-upstream-copyright.tsv"
        audited = mod.load_audited_tsv(tsv)
        self.assertIn(("seahash", "4.1.0", "MIT"), audited)
        self.assertIn(("math-delaunay", "0.5.4", "ISC"), audited)


if __name__ == "__main__":
    unittest.main()
