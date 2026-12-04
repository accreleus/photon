"""Tests for scripts/design/gen-tokens (ACC-51 / P06-023).

    python3 -B -m unittest scripts/design/test_gen_tokens.py

Standard library only. Tests that need the pinned Quasar source or a headless browser skip, and say
so, when the machine has neither; they never skip silently into a pass of the thing they check.
"""
from __future__ import annotations

import contextlib
import importlib.machinery
import importlib.util
import io
import json
import shutil
import sys
import tempfile
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))

import browser_parity  # noqa: E402
import tokens_lib  # noqa: E402
from tokens_lib import TokenError  # noqa: E402

_loader = importlib.machinery.SourceFileLoader("gen_tokens", str(HERE / "gen-tokens"))
_spec = importlib.util.spec_from_loader("gen_tokens", _loader)
gen = importlib.util.module_from_spec(_spec)
_loader.exec_module(gen)

MINIMAL = """
:root { --a: oklch(0.5 0.1 270); --b: var(--a); --c: var(--b); --s1: 4px; }
[data-theme="light"] { --a: oklch(0.9 0.02 270); }
"""


def pinned_source() -> str | None:
    return gen.read_source(gen.read_pin(), None)


class AliasResolution(unittest.TestCase):
    def test_aliases_follow_the_theme_override(self):
        t = tokens_lib.build_tokens(MINIMAL)["themes"]
        self.assertEqual(t["dark"]["c"]["css"], "oklch(0.5 0.1 270)")
        self.assertEqual(t["light"]["c"]["css"], "oklch(0.9 0.02 270)")
        self.assertEqual(t["light"]["c"]["alias"], "b")

    def test_unresolved_alias_fails(self):
        with self.assertRaisesRegex(TokenError, "unresolved var\\(--nope\\)"):
            tokens_lib.build_tokens(":root { --a: var(--nope); }")

    def test_alias_only_broken_in_light_theme_fails(self):
        css = ":root { --a: oklch(0.5 0.1 270); --b: var(--a); }\n[data-theme=\"light\"] { --b: var(--gone); }"
        with self.assertRaisesRegex(TokenError, "unresolved var\\(--gone\\)"):
            tokens_lib.build_tokens(css)

    def test_cycle_fails(self):
        with self.assertRaisesRegex(TokenError, "cycle"):
            tokens_lib.build_tokens(":root { --a: var(--b); --b: var(--a); }")

    def test_unknown_selector_fails_instead_of_dropping_tokens(self):
        with self.assertRaisesRegex(TokenError, "unrecognised selector"):
            tokens_lib.build_tokens(":root { --a: 4px; }\n.card { --b: 4px; }")

    def test_pinned_tokens_css_every_var_resolves_in_both_themes(self):
        css = pinned_source()
        if css is None:
            self.skipTest("no Quasar checkout with the pinned SHA (set QUASAR_SOURCE_ROOT)")
        import re

        declared = set(re.findall(r"^\s*--([A-Za-z0-9_-]+)\s*:", tokens_lib.strip_comments(css), re.M))
        used = set(re.findall(r"var\(\s*--([A-Za-z0-9_-]+)", tokens_lib.strip_comments(css)))
        self.assertEqual(used - declared, set(), "var() names with no declaration")
        tokens = tokens_lib.build_tokens(css)  # raises on any unresolved alias
        self.assertEqual(list(tokens["themes"]["dark"]), list(tokens["themes"]["light"]))


class ColourMaths(unittest.TestCase):
    def test_endpoints(self):
        self.assertEqual(tokens_lib.oklch_entry("oklch(1 0 0)")["srgb"]["hex"], "#FFFFFF")
        self.assertEqual(tokens_lib.oklch_entry("oklch(0 0 0)")["srgb"]["hex"], "#000000")

    def test_matches_the_existing_hand_converted_accent(self):
        # QuasarTheme.swift's accent, converted with scripts/dev/oklch-to-srgb.py.
        self.assertEqual(tokens_lib.oklch_entry("oklch(0.5998 0.2179 273.21)")["srgb"]["hex"], "#5B6BFF")

    def test_alpha_is_carried_and_p3_differs_only_slightly_for_neutrals(self):
        e = tokens_lib.oklch_entry("oklch(0.5 0 0/.25)")
        self.assertEqual(e["srgb"]["a"], 0.25)
        self.assertAlmostEqual(e["srgb"]["r"], e["p3"]["r"], places=3)


class OklchForms(unittest.TestCase):
    def test_css_color_4_forms(self):
        base = tokens_lib.parse_oklch("oklch(0.5 0.1 270 / 0.25)")
        self.assertEqual(base, (0.5, 0.1, 270.0, 0.25))
        self.assertEqual(tokens_lib.parse_oklch("oklch(50% 25% 270deg / 25%)"), (0.5, 0.1, 270.0, 0.25))
        self.assertEqual(tokens_lib.parse_oklch("oklch(0.5 none none)"), (0.5, 0.0, 0.0, 1.0))
        self.assertEqual(tokens_lib.parse_oklch("oklch(0.5 0.1 270/.09)")[3], 0.09)

    def test_malformed_or_trailing_text_is_a_token_error_never_value_error(self):
        for bad in ("oklch(0.5 0.1)", "oklch(0.5 0.1 270) extra", "oklch(0.5 0.1 270))", "oklch(a b c)",
                    "oklch(0.5 0.1 270 / )", "oklch(0.5 0.1 270turn)", "oklch(from red l c h)", "oklch(1.2.3 0 0)"):
            with self.subTest(bad):
                with self.assertRaises(TokenError):
                    tokens_lib.oklch_entry(bad)

    def test_unitless_numbers_are_not_pixel_lengths(self):
        with self.assertRaises(TokenError):
            tokens_lib.classify("x", "4")
        self.assertEqual(tokens_lib.classify("x", "4px")["px"], 4)


class SrgbForms(unittest.TestCase):
    def test_rgb_named_and_triple_spellings_are_colours(self):
        self.assertEqual(tokens_lib.classify("x", "white")["srgb"]["hex"], "#FFFFFF")
        self.assertEqual(tokens_lib.classify("x", "black")["srgb"]["hex"], "#000000")
        self.assertEqual(tokens_lib.classify("x", "rgb(8 8 12)")["srgb"]["hex"], "#08080C")
        self.assertEqual(tokens_lib.classify("x", "17, 17, 26")["srgb"]["hex"], "#11111A")
        self.assertEqual(tokens_lib.classify("x", "rgb(0 0 0 / 22%)")["srgb"]["a"], 0.22)
        self.assertEqual(tokens_lib.classify("x", "rgb(0 0 0 / .5)")["srgb"]["a"], 0.5)

    def test_oklch_round_trips_through_the_srgb_reading(self):
        e = tokens_lib.srgb_entry("rgb(91 107 255)")  # the accent's hex, #5B6BFF
        back = tokens_lib.oklch_entry("oklch(%s %s %s)" % (e["oklch"]["l"], e["oklch"]["c"], e["oklch"]["h"]))
        self.assertEqual(back["srgb"]["hex"], "#5B6BFF")
        self.assertAlmostEqual(e["oklch"]["l"], 0.5998, places=2)

    def test_p3_is_converted_and_white_is_white_in_both(self):
        white = tokens_lib.srgb_entry("white")
        self.assertEqual((white["p3"]["r"], white["p3"]["g"], white["p3"]["b"]), (1.0, 1.0, 1.0))
        red = tokens_lib.srgb_entry("rgb(255 0 0)")
        # sRGB red sits inside Display P3: less than full red there, with some green.
        self.assertLess(red["p3"]["r"], 0.95)
        self.assertGreater(red["p3"]["g"], 0.1)
        # Matches the oklch path for the same colour.
        accent = tokens_lib.oklch_entry("oklch(0.5998 0.2179 273.21)")
        again = tokens_lib.srgb_entry("rgb(91 107 255)")
        for channel in "rgb":
            self.assertAlmostEqual(accent["p3"][channel], again["p3"][channel], places=2)

    def test_alpha_forms(self):
        self.assertEqual(tokens_lib.srgb_entry("rgb(0 0 0 / 50%)")["srgb"]["a"], 0.5)
        self.assertEqual(tokens_lib.srgb_entry("rgb(0 0 0 / 50%)")["p3"]["a"], 0.5)
        self.assertEqual(tokens_lib.srgb_entry("rgb(0 0 0 / .5)")["oklch"]["alpha"], 0.5)
        self.assertEqual(tokens_lib.srgb_entry("rgb(0 0 0 / 0.25)")["srgb"]["a"], 0.25)
        self.assertEqual(tokens_lib.srgb_entry("rgb(0 0 0)")["srgb"]["a"], 1.0)

    def test_classify_routes_each_spelling(self):
        self.assertEqual(tokens_lib.classify("x", "17, 17, 26")["type"], "color")
        self.assertEqual(tokens_lib.classify("x", "17,17,26")["srgb"]["hex"], "#11111A")
        self.assertEqual(tokens_lib.classify("x", "oklch(0.5 0.1 270)")["type"], "color")
        self.assertEqual(tokens_lib.classify("x", "4px")["type"], "length")
        # A triple with fractions or a fourth channel is not a colour this file uses.
        for bad in (".5, 1, 2", "1.5, 2, 3", "1, 2, 3, 4", "1, 2"):
            with self.subTest(bad):
                with self.assertRaises(TokenError):
                    tokens_lib.classify("x", bad)

    def test_malformed_srgb_is_a_token_error(self):
        for bad in ("rgb(1 2)", "rgb(256 0 0)", "rgb(1, 2, 3)", "rgb(1 2 3) x"):
            with self.subTest(bad):
                with self.assertRaises(TokenError):
                    tokens_lib.srgb_entry(bad)


class SourceLookup(unittest.TestCase):
    def test_checkout_lacking_the_commit_is_an_error_not_a_skip(self):
        with tempfile.TemporaryDirectory() as tmp:
            import subprocess

            subprocess.run(["git", "init", "-q", tmp], check=True)
            saved = gen.candidate_roots
            gen.candidate_roots = lambda explicit: [Path(tmp)]
            try:
                with self.assertRaisesRegex(TokenError, "lacks pinned commit"):
                    gen.read_source(gen.read_pin(), None)
            finally:
                gen.candidate_roots = saved

    def test_no_checkout_at_all_is_none(self):
        saved = gen.candidate_roots
        gen.candidate_roots = lambda explicit: [Path("/nonexistent/quasar")]
        try:
            self.assertIsNone(gen.read_source(gen.read_pin(), None))
        finally:
            gen.candidate_roots = saved

    def test_exit_sentinel_is_not_pythons_own_error_code(self):
        self.assertEqual(gen.EXIT_NO_SOURCE, 78)


class GeneratedFiles(unittest.TestCase):
    def test_committed_files_are_self_consistent_and_pinned(self):
        err = io.StringIO()
        with contextlib.redirect_stderr(err), contextlib.redirect_stdout(io.StringIO()):
            rc = gen.check(gen.read_pin(), None)
        self.assertIn(rc, (0, gen.EXIT_NO_SOURCE), err.getvalue())

    def test_check_fails_when_a_generated_file_is_stale(self):
        with tempfile.TemporaryDirectory() as tmp:
            tmp = Path(tmp)
            swift, css, js = tmp / "T.swift", tmp / "t.css", tmp / "tokens.json"
            for src, dst in ((gen.SWIFT_OUT, swift), (gen.CSS_OUT, css), (gen.TOKENS_JSON, js)):
                shutil.copy(src, dst)
            originals = (gen.SWIFT_OUT, gen.CSS_OUT, gen.TOKENS_JSON)
            gen.SWIFT_OUT, gen.CSS_OUT, gen.TOKENS_JSON = swift, css, js
            try:
                with contextlib.redirect_stderr(io.StringIO()), contextlib.redirect_stdout(io.StringIO()):
                    self.assertIn(gen.check(gen.read_pin(), None), (0, gen.EXIT_NO_SOURCE))
                    swift.write_text(swift.read_text() + "// edited by hand\n")
                    self.assertEqual(gen.check(gen.read_pin(), None), 1)
                    shutil.copy(originals[0], swift)
                    data = json.loads(js.read_text())
                    data["source"]["sha"] = "0" * 40  # as if the pin moved and nobody regenerated
                    js.write_text(json.dumps(data, indent=2) + "\n")
                    self.assertEqual(gen.check(gen.read_pin(), None), 1)
            finally:
                gen.SWIFT_OUT, gen.CSS_OUT, gen.TOKENS_JSON = originals

    def test_regeneration_from_the_pin_reproduces_the_committed_files(self):
        css = pinned_source()
        if css is None:
            self.skipTest("no Quasar checkout with the pinned SHA (set QUASAR_SOURCE_ROOT)")
        self.assertEqual(gen.diff_report(gen.render_all(gen.build(gen.read_pin(), css))), [])


class BrowserParity(unittest.TestCase):
    def test_all_colour_tokens_within_one_255th_of_chrome(self):
        css, browser = pinned_source(), browser_parity.find_browser()
        if css is None or browser is None:
            self.skipTest("needs the pinned Quasar source and a headless Chrome/Chromium (set CHROME)")
        tokens = json.loads(gen.TOKENS_JSON.read_text())
        rows = browser_parity.compare(tokens, css, browser)
        self.assertGreaterEqual(len(rows), 10)
        bad = [r for r in rows if r["delta"] > 1]
        self.assertEqual(bad, [])


if __name__ == "__main__":
    unittest.main()
