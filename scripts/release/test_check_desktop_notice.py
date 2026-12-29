#!/usr/bin/env python3
"""Unit tests for scripts/release/check_desktop_notice.py."""
from __future__ import annotations

import io
import sys
import unittest
from contextlib import redirect_stderr
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import check_desktop_notice as mod  # noqa: E402
import embedded_notices  # noqa: E402

KIT = Path(__file__).resolve().parents[2] / "third_party/gpui_ui_kit/src"
PANEL = "gpui_ui_kit::swipe_panel::SwipePanelEntity"
CLEAN = [
    "main",
    "<gpui_ui_kit::input::Input>::placeholder::<alloc::string::String>",
    "gpui_ui_kit::input::INPUT_ENTITIES::{constant#0}",
    # Shared code that only names the panel's type.
    f"core::ptr::drop_glue::<gpui::app::entity_map::Entity<{PANEL}>>",
    f"<gpui::app::context::Context<{PANEL}>>::entity",
]


class CheckDesktopNoticeTest(unittest.TestCase):
    def test_no_sign_of_the_code_passes(self) -> None:
        self.assertIsNone(mod.problem(CLEAN, ""))

    def test_each_form_of_the_code_fails_until_the_notice_is_there(self) -> None:
        for name in (
            f"<{PANEL}>::end_drag",
            f"<{PANEL} as gpui::element::Render>::render",
            f"<<{PANEL} as gpui::element::Render>::render::{{closure#0}} as core::ops::FnOnce<()>>::call_once",
            f"core::ptr::drop_glue::<{PANEL}>",
            f"core::ptr::drop_in_place::<{PANEL}>",
            f"core::ptr::drop_in_place<{PANEL}>",
            "<gpui_ui_kit::mobile::momentum::VelocityTracker>::velocity",
            "gpui_ui_kit::swipe_panel::SWIPE_PANEL_ENTITIES::{constant#0}",
            # Only the state shows here: the function is the standard library's.
            "<std::sys::thread_local::Storage<()>>::get_or_init_slow::<gpui_ui_kit::swipe_panel::"
            "SWIPE_PANEL_ENTITIES::__rust_std_internal_init_fn>",
        ):
            with self.subTest(name):
                self.assertIn("has code derived", mod.problem([*CLEAN, name], "") or "")
                hashed = name.replace("gpui_ui_kit", "gpui_ui_kit[82bf7e594712d1a1]")
                self.assertIn("has code derived", mod.problem([*CLEAN, hashed], "") or "")
                self.assertIsNone(mod.problem([*CLEAN, name], f"x\n{mod.NOTICE}\n"))

    def test_symbols_that_cannot_tell_fail(self) -> None:
        for names in ([], ["main"], CLEAN[:2], [CLEAN[0], CLEAN[2]],
            [*CLEAN[:2], "gpui_ui_kit::number_input::NUMBER_INPUT_ENTITIES::{constant#0}"], ["_RNvNtCs1_11gpui_ui_kit5input3new"]):
            with self.subTest(names):
                self.assertIn("cannot tell", mod.problem(names, "") or "")

    def test_a_name_is_made_plain(self) -> None:
        for name, plain in (
            ("__RNvCs1_4main", "_RNvCs1_4main"),
            ("_RNvCs1_4main", "_RNvCs1_4main"),
            ("_RNvCs1_4main.llvm.55", "_RNvCs1_4main"),
            ("__RNvCs1_4main$tlv$init", "_RNvCs1_4main"),
            ("_ZN4main17h0123456789abcdefE.llvm.55", "_ZN4main17h0123456789abcdefE.llvm.55"),
            ("_main", "_main"),
        ):
            self.assertEqual(mod.plain(name), plain)

    def test_an_unreadable_binary_fails(self) -> None:
        with redirect_stderr(io.StringIO()):
            self.assertEqual(mod.main(["/nonexistent", __file__]), 1)
            self.assertEqual(mod.main([]), 2)

    def test_the_names_are_those_of_the_source(self) -> None:
        self.assertIn(f"static {mod.STATE[2:]}", (KIT / "swipe_panel.rs").read_text(encoding="utf-8"))
        inputs = [KIT / "input.rs", *sorted((KIT / "input").glob("*.rs"))]
        text = "".join(p.read_text(encoding="utf-8") for p in inputs)
        self.assertIn(f"static {mod.CONTROL_STATE[2:]}", text)
        tables = (embedded_notices.WEB_LINES, embedded_notices.EMBEDDED_LINES)
        self.assertTrue(any(mod.NOTICE in table.get("gpui-ui-kit", ()) for table in tables))
        # Only the swipe panel uses the file from gpui-mobile; the two others pass its names on.
        users = {
            str(p.relative_to(KIT))
            for p in KIT.rglob("*.rs")
            if any(n in p.read_text(encoding="utf-8") for n in ("VelocityTracker", "MomentumScroller"))
        }
        self.assertEqual(users, {"swipe_panel.rs", "lib.rs", "mobile/mod.rs", "mobile/momentum.rs"})


if __name__ == "__main__":
    unittest.main()
