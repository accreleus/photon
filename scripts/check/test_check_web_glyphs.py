"""Self-test of scripts/check/check-web-glyphs.py, on this repository's fonts and small sources."""
import importlib.util
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
spec = importlib.util.spec_from_file_location("check_web_glyphs", ROOT / "scripts/check/check-web-glyphs.py")
glyphs = importlib.util.module_from_spec(spec)
spec.loader.exec_module(glyphs)


class Literals(unittest.TestCase):
    def texts(self, source):
        return [text for _, text in glyphs.literals(source)]

    def test_reads_every_kind_of_literal_and_no_comment(self):
        source = """
// "a comment"
/* "another" */ /// "a doc"
#[doc = "a doc attribute"]
fn f<'a>(x: &'a str) { g("one \\" two", '♡', r#"raw "♥" "#, "\\u{2715}", '\\'', '\\u{2661}') }
"""
        self.assertEqual(self.texts(source), ['one \\" two', "♡", 'raw "♥" ', "✕", "\\'", "♡"])

    def test_leaves_test_items_out_and_goes_on_after_them(self):
        source = """
#[cfg(test)]
mod tests { fn t() { let x = "}"; if x { "inside" } } }
#[cfg(test)]
mod more_tests;
#[cfg(all(test, unix))]
fn helper() { "helper" }
const AFTER: &str = "after";
"""
        self.assertEqual(self.texts(source), ["after"])

    def test_says_the_line(self):
        self.assertEqual(list(glyphs.literals('fn f() {\n\n    g("x");\n}')), [(3, "x")])


class Fonts(unittest.TestCase):
    def test_reads_the_faces_of_the_build_and_their_characters(self):
        fonts = glyphs.fonts(ROOT)
        self.assertEqual(len(fonts), 8)
        have = {font.stem: glyphs.characters(font.read_bytes()) for font in fonts}
        for face in have.values():
            self.assertTrue(set(map(ord, "AZaz09…·×")) <= face)
            self.assertFalse(set(map(ord, "♥♡✕⌘⌥⌃")) & face)
        self.assertIn(ord("✓"), have["IBMPlexSans-Regular"])
        self.assertNotIn(ord("✓"), have["Sora-Regular"])
        self.assertTrue(set(map(ord, "▶↵←↑→↓")) <= have["GeistMono-Regular"])


class Check(unittest.TestCase):
    """On a copy with one view of its own, and no list of exceptions."""

    def problems(self, view, exceptions=()):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            for font in [ROOT / glyphs.BUILD, *glyphs.fonts(ROOT)]:
                copy = root / font.relative_to(ROOT)
                copy.parent.mkdir(parents=True, exist_ok=True)
                copy.symlink_to(font)
            toolkit = root / glyphs.KIT / "checkbox.rs"
            toolkit.parent.mkdir(parents=True)
            toolkit.write_text('fn mark() { "☰" }')
            source = root / glyphs.APP / "view.rs"
            source.parent.mkdir(parents=True)
            source.write_text(view)
            kept = glyphs.NOT_DRAWN, glyphs.KNOWN_GAPS
            glyphs.NOT_DRAWN, glyphs.KNOWN_GAPS = list(exceptions), []
            try:
                return glyphs.check(root)
            finally:
                glyphs.NOT_DRAWN, glyphs.KNOWN_GAPS = kept

    def test_passes_what_any_one_font_has(self):
        self.assertEqual(self.problems('fn f() { "✓ Play ▶ ↵" }'), [])

    def test_fails_for_a_character_that_no_font_has(self):
        (problem,) = self.problems('fn f() {\n "♡" }')
        self.assertIn("shells/photon/src/view.rs:2: '♡' (U+2661", problem)

    def test_reads_the_toolkit_only_where_the_app_uses_it(self):
        (problem,) = self.problems("use gpui_ui_kit::Checkbox;")
        self.assertIn("checkbox.rs:1: '☰'", problem)

    def test_fails_for_a_part_of_the_toolkit_that_it_does_not_know(self):
        (problem,) = self.problems("use gpui_ui_kit::{Notification};")
        self.assertIn("`Notification` of the toolkit is new here", problem)

    def test_an_exception_holds_and_a_stale_one_fails(self):
        exception = ("shells/photon/src/view.rs", "♡", "why")
        self.assertEqual(self.problems('fn f() { "♡" }', [exception]), [])
        (problem,) = self.problems('fn f() { "x" }', [exception])
        self.assertIn("take it out", problem)


if __name__ == "__main__":
    unittest.main()
