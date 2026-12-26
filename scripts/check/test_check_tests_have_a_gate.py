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
VENDORED_LIB = "third_party/kit/src/lib.rs"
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

    def test_two_tests_of_one_name_in_a_file_are_two(self):
        windows = '#[cfg(target_os = "windows")]\nmod there {\n' + test_fn("same") + "}\n"
        self.write(LIB, "mod here {\n" + test_fn("same") + "}\n" + windows)
        self.says("no gate runs 1 test(s) of core/src/lib.rs", "there::same")

    def test_required_features_count_without_a_path(self):
        table = '[[test]]\nname = "far"\nrequired-features = ["unknown"]\n'
        self.write("core/Cargo.toml", MANIFEST + table)
        for file in ("core/tests/far.rs", "core/tests/far/main.rs"):
            self.write(file, test_fn("far_away"))
            self.says(f"no gate runs 1 test(s) of {file}", "far_away")
            (self.root / file).unlink()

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

    def test_programs_that_cargo_finds_by_their_place_are_read(self):
        table = '[[bin]]\nname = "named"\nrequired-features = ["unknown"]\n'
        self.write("core/Cargo.toml", MANIFEST + table)
        for file in ("main.rs", "bin/tool.rs", "bin/other/main.rs"):
            self.write(f"core/src/{file}", test_fn("in_a_program"))
        self.is_green()
        self.write("core/src/bin/named.rs", test_fn("in_a_program"))
        self.says("no gate runs 1 test(s) of core/src/bin/named.rs")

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

    def test_a_file_compiled_by_itself_has_no_conditions_around_it(self):
        self.write(LIB, test_fn("plain") + '#[cfg(target_family = "wasm")]\nmod rules;\n')
        windows = test_fn("elsewhere", 'cfg(target_os = "windows")')
        self.write("core/src/rules.rs", test_fn("rule") + windows)
        self.gate("cargo test --workspace", "rustc --test core/src/rules.rs -o rules")
        self.says("no gate runs 1 test(s) of core/src/rules.rs", "elsewhere")

    def test_a_loop_over_names_is_one_command_for_each(self):
        self.write(LIB, test_fn("plain") + '#[cfg(target_family = "wasm")]\nmod rules;\n#[cfg(target_family = "wasm")]\nmod more;\n')
        for name in ("rules", "more"):
            self.write(f"core/src/{name}.rs", test_fn(name))
        loop = """#!/usr/bin/env bash
place=core/src
alone="{}"
for name in $alone; do
    rustc --test "$place/$name.rs" -o "$tests/$name"
done
"""
        self.gate("cargo test --workspace", "scripts/check/alone.sh")
        self.write("scripts/check/alone.sh", loop.format("rules more"))
        self.is_green()
        self.write("scripts/check/alone.sh", loop.format("rules"))
        self.says("no gate runs 1 test(s) of core/src/more.rs")
        # Not after the loop, not in another one, and not with another value.
        command = '    rustc --test "$place/$name.rs" -o "$tests/$name"\n'
        for instead in (
            "done\n" + command + "while true; do\n",
            "done\nfor name in *.rs; do\n" + command,
            "    name=other\n" + command,
        ):
            self.write("scripts/check/alone.sh", loop.format("rules more").replace(command, instead))
            with self.assertRaisesRegex(mod.Unreadable, "alone.sh: which file is"):
                mod.check(self.root)

    def test_a_file_that_a_command_found_is_no_gate_for_a_file_here(self):
        self.write("core/src/rules.rs", test_fn("rule"))
        self.write(LIB, test_fn("plain") + "mod rules;\n")
        self.gate("cargo test --lib plain", 'rustc --test "$(folder_of core)/src/rules.rs"')
        self.says("no gate runs 1 test(s) of core/src/rules.rs", "rule")

    def test_a_package_the_check_cannot_name_is_refused(self):
        self.gate("cargo test -p $pkg --lib")
        with self.assertRaisesRegex(mod.Unreadable, r"ci\.yml: no package \$pkg .*-p \$pkg --lib"):
            mod.check(self.root)

    def test_an_option_the_check_does_not_know_is_refused(self):
        self.gate("cargo test --all-features")
        with self.assertRaisesRegex(mod.Unreadable, "--all-features"):
            mod.check(self.root)


class Exceptions(Repository):
    def setUp(self):
        super().setUp()
        self.write(LIB, test_fn("plain") + test_fn("lost", 'cfg(feature = "unknown")'))

    def only_a_vendored_test_is_lost(self):
        self.write(LIB, test_fn("plain"))
        self.write("third_party/kit/Cargo.toml", '[package]\nname = "kit"\n')
        self.write(VENDORED_LIB, test_fn("upstreams"))

    def test_a_file_a_folder_or_one_test_can_be_excepted(self):
        for place in (LIB, "core/src/", f"{LIB}::lost"):
            self.write(mod.EXCEPTIONS, f"# why\n\n{place} | 1 | needs a device (#1)\n")
            self.is_green()

    def test_an_exception_for_one_test_does_not_cover_another(self):
        self.write(mod.EXCEPTIONS, f"{LIB}::plain | 1 | needs a device (#1)\n")
        self.says("lost", "nothing is held back any more by core/src/lib.rs::plain")

    def test_an_exception_that_no_longer_applies_is_an_error(self):
        self.write(mod.EXCEPTIONS, f"{LIB} | 1 | needs a device (#1)\n")
        self.write(LIB, test_fn("plain"))
        self.says("nothing is held back any more by core/src/lib.rs")

    def test_an_exception_does_not_hide_a_new_test(self):
        for place in (LIB, "core/src/"):
            self.write(mod.EXCEPTIONS, f"{place} | 1 | needs a device (#1)\n")
            self.write(LIB, test_fn("lost", 'cfg(feature = "unknown")') + test_fn("plain"))
            self.is_green()
            more = test_fn("new", 'cfg(feature = "unknown")')
            self.write(LIB, (self.root / LIB).read_text() + more)
            self.says(f"{place} holds back 2 tests, not 1")

    def test_only_a_vendored_crates_exception_may_leave_out_the_number(self):
        for line in ("needs a device (#1)", "many | needs a device (#1)"):
            self.write(mod.EXCEPTIONS, f"{LIB} | {line}\n")
            with self.assertRaisesRegex(mod.Unreadable, "no number of tests"):
                mod.check(self.root)
        self.only_a_vendored_test_is_lost()
        self.write(mod.EXCEPTIONS, f"{VENDORED_LIB} | upstream's: vendored, not built here\n")
        self.is_green()
        self.write(mod.EXCEPTIONS, f"{VENDORED_LIB} | 2 | upstream's: vendored, not built here\n")
        self.says("holds back 1 tests, not 2")

    def test_the_vendored_words_are_no_reason_for_our_own_tests(self):
        for count in ("", "1 | "):
            self.write(mod.EXCEPTIONS, f"{LIB} | {count}vendored, not built here\n")
            with self.assertRaisesRegex(mod.Unreadable, "no issue number.*third_party/"):
                mod.check(self.root)
        self.write(mod.EXCEPTIONS, f"{LIB} | vendored, not built here (#1)\n")
        with self.assertRaisesRegex(mod.Unreadable, "no number of tests"):
            mod.check(self.root)

    def test_a_red_answer_ends_with_what_to_do(self):
        lines, good = mod.check(self.root)
        self.assertFalse(good)
        self.assertRegex(lines[-1], "What to do: add a gate .*tests-without-a-gate.txt.*--gates")

    def test_a_line_without_a_reason_is_refused(self):
        self.write(mod.EXCEPTIONS, LIB + "\n")
        with self.assertRaisesRegex(mod.Unreadable, "no reason"):
            mod.check(self.root)

    def test_a_reason_needs_a_number_or_the_vendored_words(self):
        self.write(mod.EXCEPTIONS, f"{LIB} | 1 | needs a device (#1)\n")
        self.is_green()
        for line in (f"{LIB} | 1", f"{LIB} | 1 | later"):
            self.write(mod.EXCEPTIONS, line + "\n")
            with self.assertRaisesRegex(mod.Unreadable, "no issue number"):
                mod.check(self.root)


if __name__ == "__main__":
    unittest.main()
