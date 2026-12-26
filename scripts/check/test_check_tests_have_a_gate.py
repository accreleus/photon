#!/usr/bin/env python3
"""Unit tests for scripts/check/check-tests-have-a-gate.py, on a small repository of their own."""
import importlib.util
import sys
import tempfile
import unittest
from pathlib import Path

SCRIPT = Path(__file__).resolve().parent / "check-tests-have-a-gate.py"
sys.dont_write_bytecode = True
spec = importlib.util.spec_from_file_location("check_tests_have_a_gate", SCRIPT)
assert spec is not None and spec.loader is not None
mod = importlib.util.module_from_spec(spec)
spec.loader.exec_module(mod)

LIB = "core/src/lib.rs"
CI = ".github/workflows/ci.yml"
HEAD = "jobs:\n  test:\n    runs-on: ubuntu-latest\n    steps:\n"
MANIFEST = """[package]
name = "core"
[features]
default = []
http = []
artwork = ["http"]
unknown = []
"""


def test_fn(name, *attributes):
    return "".join(f"#[{a}]\n" for a in attributes) + f"#[test]\nfn {name}() {{}}\n"


class Repository(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.root = Path(folder.name).resolve()
        self.write("Cargo.toml", '[workspace]\nmembers = ["core"]\n')
        self.write("core/Cargo.toml", MANIFEST)
        self.write(mod.LOCAL_GATE, "")
        self.gate("cargo test --workspace")
        self.write(LIB, test_fn("plain"))

    def write(self, name, text):
        file = self.root / name
        file.parent.mkdir(parents=True, exist_ok=True)
        file.write_text(text)

    def gate(self, *commands):
        self.write(CI, HEAD + "".join(f"      - run: {c}\n" for c in commands))

    def says(self, *parts):
        """The check is red, and one of its lines has all of `parts`."""
        lines, good = mod.check(self.root)
        self.assertFalse(good, lines)
        whole = "\n".join(lines)
        for part in parts:
            self.assertIn(part, whole)

    def is_green(self):
        lines, good = mod.check(self.root)
        self.assertTrue(good, lines)


class Features(Repository):
    def test_a_test_that_a_gate_runs_is_not_reported(self):
        self.is_green()

    def test_a_test_behind_a_feature_no_gate_asks_for_is_found(self):
        self.write(LIB, test_fn("plain") + test_fn("lost", 'cfg(feature = "unknown")'))
        self.says("no gate runs 1 test(s) of core/src/lib.rs", 'feature = "unknown"', "lost")

    def test_a_feature_that_another_one_turns_on_counts(self):
        self.write(LIB, test_fn("fetches", 'cfg(feature = "http")'))
        self.gate("cargo test -p core --features artwork")
        self.is_green()

    def test_a_condition_on_the_module_or_the_whole_file_counts(self):
        gated = '#[cfg(all(test, feature = "http"))]\nmod tests {\n' + test_fn("inside") + "}\n"
        self.write(LIB, test_fn("plain") + gated)
        self.says("tests::inside")
        self.write(LIB, test_fn("plain") + "mod other;\n")
        self.write("core/src/other.rs", '#![cfg(feature = "http")]\n' + test_fn("inside"))
        self.says("other::inside")

    def test_the_system_is_the_jobs(self):
        self.write(LIB, test_fn("mac_only", 'cfg(target_os = "macos")') + test_fn("plain"))
        self.says("mac_only")
        text = (self.root / CI).read_text()
        self.write(CI, text.replace("ubuntu-latest", "macos-15"))
        self.is_green()

    def test_required_features_of_a_test_program_count(self):
        table = '[[test]]\nname = "far"\npath = "tests/far.rs"\nrequired-features = ["http"]\n'
        self.write("core/Cargo.toml", MANIFEST + table)
        self.write("core/tests/far.rs", test_fn("far_away"))
        self.says("core/tests/far.rs")
        self.gate("cargo test --workspace", "cargo test -p core --features http --test far")
        self.is_green()


class Source(Repository):
    def test_an_included_file_is_read(self):
        included = '#[cfg(feature = "http")]\nmod tests {\n    include!("more.rs");\n}\n'
        self.write(LIB, test_fn("plain") + included)
        self.write("core/src/more.rs", test_fn("included"))
        self.says("core/src/more.rs", "tests::included")

    def test_a_file_that_no_module_names_is_found(self):
        self.write("core/src/forgotten.rs", test_fn("never_compiled"))
        self.says("core/src/forgotten.rs", "a file that no module names")

    def test_comments_and_strings_are_no_tests(self):
        self.write(LIB, test_fn("plain") + '// #[test] fn a() {}\nconst B: &str = "#[test] {";\n')
        self.is_green()

    def test_a_test_written_in_a_macro_is_refused(self):
        body = "macro_rules! many { () => { #[test] fn hidden() {} } }\n"
        self.write(LIB, test_fn("plain") + body)
        with self.assertRaisesRegex(mod.Unreadable, "inside a function or a macro"):
            mod.check(self.root)


class Commands(Repository):
    def test_a_name_filter_and_a_skip_leave_the_others_out(self):
        self.write(LIB, test_fn("plain") + test_fn("other"))
        self.gate("cargo test -p core plain")
        self.says("other")
        self.gate("cargo test -p core -- --skip other")
        self.says("other")

    def test_a_command_that_runs_no_test_is_an_error(self):
        self.gate("cargo test --workspace", "cargo test -p core renamed::")
        self.says("ci.yml runs no test: -p core renamed::")

    def test_building_or_naming_a_test_command_is_no_gate(self):
        self.gate("cargo test --workspace --no-run", "echo 'cargo test --workspace'")
        self.says("plain")
        self.write(CI, HEAD + "      # - run: cargo test --workspace\n")
        self.says("plain")

    def test_a_script_counts_only_where_a_gate_starts_it(self):
        self.write("scripts/check/check-core.sh", "cargo_root test -p core\n")
        self.gate("echo hello")
        self.says("plain")
        self.gate("scripts/check/check-core.sh")
        self.is_green()

    def test_a_steps_folder_is_not_the_next_ones(self):
        self.write("app/Cargo.toml", '[package]\nname = "app"\n[workspace]\n')
        self.write("app/src/lib.rs", test_fn("in_the_app"))
        root_step = "      - run: cargo test --workspace\n"
        first = "      - working-directory: app\n        run: cargo test\n"
        last = "      - run: cargo test\n        working-directory: app\n"
        for step in (first, last):
            self.write(CI, HEAD + step + root_step)
            self.is_green()
        self.write(CI, HEAD + root_step)
        self.says("app/src/lib.rs")
        defaults = "    defaults:\n      run:\n        working-directory: app\n    steps:\n"
        own = "      - run: cargo test --workspace\n        working-directory: .\n"
        self.write(CI, HEAD.replace("    steps:\n", defaults) + own + "      - run: cargo test\n")
        self.is_green()

    def test_an_option_the_check_does_not_know_is_refused(self):
        self.gate("cargo test --all-features")
        with self.assertRaisesRegex(mod.Unreadable, "--all-features"):
            mod.check(self.root)


class Exceptions(Repository):
    def setUp(self):
        super().setUp()
        self.write(LIB, test_fn("plain") + test_fn("lost", 'cfg(feature = "unknown")'))

    def test_a_file_a_folder_or_one_test_can_be_excepted(self):
        for place in (LIB, "core/src/", f"{LIB}::lost"):
            self.write(mod.EXCEPTIONS, f"# why\n\n{place} | needs a device (#1)\n")
            self.is_green()

    def test_an_exception_for_one_test_does_not_cover_another(self):
        self.write(mod.EXCEPTIONS, f"{LIB}::plain | needs a device (#1)\n")
        self.says("lost", "nothing is held back any more by core/src/lib.rs::plain")

    def test_an_exception_that_no_longer_applies_is_an_error(self):
        self.write(mod.EXCEPTIONS, f"{LIB} | needs a device (#1)\n")
        self.write(LIB, test_fn("plain"))
        self.says("nothing is held back any more by core/src/lib.rs")

    def test_a_reason_needs_a_number_or_the_vendored_words(self):
        self.write(mod.EXCEPTIONS, f"{LIB} | upstream's: vendored, not built here\n")
        self.is_green()
        for line in (LIB, f"{LIB} | later"):
            self.write(mod.EXCEPTIONS, line + "\n")
            with self.assertRaisesRegex(mod.Unreadable, "no issue number"):
                mod.check(self.root)


if __name__ == "__main__":
    unittest.main()
