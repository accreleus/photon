#!/usr/bin/env python3
"""Black-box tests for the generated-model post-processor (additive decoding, ACC-35)."""

import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

SCRIPT = Path(__file__).with_name("postprocess-api.py")

ENUM = """\
#[derive(
    :: serde :: Deserialize,
    :: serde :: Serialize,
    Clone,
    Copy,
    Debug,
    Eq,
    Hash,
    Ord,
    PartialEq,
    PartialOrd,
)]
pub enum SessionKind {
    #[serde(rename = "play")]
    Play,
    #[serde(rename = "parked")]
    Parked,
}
impl ::std::fmt::Display for SessionKind {
    fn fmt(&self, f: &mut ::std::fmt::Formatter<'_>) -> ::std::fmt::Result {
        match *self {
            Self::Play => f.write_str("play"),
            Self::Parked => f.write_str("parked"),
        }
    }
}
"""

STRICT_STRUCT = """\
#[derive(:: serde :: Deserialize, :: serde :: Serialize, Clone, Debug)]
#[serde(deny_unknown_fields)]
pub struct {name} {{
    pub id: i32,
{extra}}}
"""


def run(source: str):
    with tempfile.TemporaryDirectory() as directory:
        path = Path(directory) / "generated.rs"
        path.write_text(source, encoding="utf-8")
        result = subprocess.run(
            [sys.executable, str(SCRIPT), str(path)], capture_output=True, text=True
        )
        return result, path.read_text(encoding="utf-8")


def fixture(session_extra: str = "    pub kind: SessionKind,\n") -> str:
    return (
        ENUM
        + STRICT_STRUCT.format(name="Session", extra=session_extra)
        + STRICT_STRUCT.format(name="Other", extra="    pub kind: SessionKind,\n")
    )


class PostprocessApiTests(unittest.TestCase):
    def test_removes_deny_unknown_fields_from_every_struct(self):
        result, output = run(fixture())
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertNotIn("deny_unknown_fields", output)

    def test_session_kind_defaults_to_play_when_absent(self):
        result, output = run(fixture())
        self.assertEqual(result.returncode, 0, result.stderr)
        session = output.split("pub struct Session {")[1].split("}\n")[0]
        self.assertIn("#[serde(default)]\n    pub kind: SessionKind,", session)
        self.assertIn(
            "impl ::std::default::Default for SessionKind {\n"
            "    fn default() -> Self {\n"
            "        Self::Play\n",
            output,
        )

    def test_default_rule_is_narrow(self):
        _, output = run(fixture())
        other = output.split("pub struct Other {")[1]
        self.assertNotIn("#[serde(default)]", other)

    def test_fails_loudly_when_the_targeted_field_disappears(self):
        result, _ = run(fixture(session_extra="    pub kind: Option<SessionKind>,\n"))
        self.assertNotEqual(result.returncode, 0)

    def test_fails_when_deny_unknown_fields_survives_in_a_combined_attribute(self):
        source = fixture().replace(
            "#[serde(deny_unknown_fields)]\npub struct Other",
            "#[serde(rename_all = \"x\", deny_unknown_fields)]\npub struct Other",
        )
        result, _ = run(source)
        self.assertNotEqual(result.returncode, 0)

    def test_missing_field_rule_skips_already_processed_output(self):
        import importlib.util

        spec = importlib.util.spec_from_file_location("postprocess_api", SCRIPT)
        module = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(module)
        _, once = run(fixture())
        twice = module.apply_missing_field_defaults(once)
        self.assertEqual(twice, once)


if __name__ == "__main__":
    unittest.main()
