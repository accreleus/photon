#!/usr/bin/env python3
"""Make the generated OpenAPI models decode additively (NCR-19, POL-07).

`cargo typify` renders every `type: string, enum: [...]` schema as a *closed* Rust enum: an
unrecognized value is a hard `Deserialize` failure. On the wire that means a single new server-side
`state`/`codec`/`token_type` value makes the whole response undecodable, which turns an additive
server upgrade into a dead client — the opposite of what the contract promises ("optional features
degrade additively ... ordinary server and client upgrades do not force lockstep").

This step runs after `cargo typify` inside `scripts/codegen/gen-api.sh` and rewrites every generated string
enum to carry a trailing

    #[serde(untagged)]
    Unknown(String)

fallback. `#[serde(untagged)]` on a single variant (serde >= 1.0.181) makes it the deserialization
fallback for values no named variant matches, and serializes it back as the bare string it came in
as, so an unknown value round-trips instead of being lost.

Two further rules run in the same pass:

* **Unknown struct fields are ignored (ACC-35 / P06-009, #277).** typify emits
  `#[serde(deny_unknown_fields)]` on every object whose schema says `additionalProperties: false`.
  The contract adds response fields additively, so on a response that attribute turns any new
  server field into a decode failure. Every occurrence is removed. Request bodies lose it too, which
  is harmless: Photon only serializes them.
* **Documented missing-field defaults (ACC-35 / R3a).** See `MISSING_FIELD_DEFAULTS`: the one
  place where a field the contract now requires is still decoded when a pre-0.6 server omits it.

Two deliberate non-changes:

* `FromStr` / `TryFrom` stay **strict**. Those are the parse-a-caller-supplied-string paths, where a
  typo should still be an error; only wire decoding is additive.
* `Copy` is dropped from the affected enums (the payload is a `String`). Nothing generated derives
  `Copy` on a struct containing one, so the change is contained to the enums themselves.

The transform is deterministic and idempotent-by-regeneration: `gen-api.sh` always re-runs typify
from scratch and then applies this, so the CI no-diff gate compares like with like.

Usage: scripts/codegen/postprocess-api.py <generated.rs>
"""

from __future__ import annotations

import re
import sys

# A typify string enum: a fixed derive list, then a body of unit variants only.
ENUM_RE = re.compile(
    r"#\[derive\(\n"
    r"    :: serde :: Deserialize,\n"
    r"    :: serde :: Serialize,\n"
    r"    Clone,\n"
    r"    Copy,\n"
    r"    Debug,\n"
    r"    Eq,\n"
    r"    Hash,\n"
    r"    Ord,\n"
    r"    PartialEq,\n"
    r"    PartialOrd,\n"
    r"\)\]\n"
    r"pub enum (?P<name>\w+) \{\n"
    r"(?P<body>(?:    (?:#\[serde\(rename = \"[^\"]*\"\)\]|\w+,)\n)+)"
    r"\}\n"
)

DERIVE = """#[derive(
    :: serde :: Deserialize,
    :: serde :: Serialize,
    Clone,
    Debug,
    Eq,
    Hash,
    Ord,
    PartialEq,
    PartialOrd,
)]
"""

UNKNOWN_DOC = (
    '    #[doc = r" A value this build does not know. Added by `scripts/codegen/postprocess-api.py` (POL-07)"]\n'
    '    #[doc = r" so an additive server release stays decodable; round-trips the original string."]\n'
)


DENY_UNKNOWN_RE = re.compile(r"^[ \t]*#\[serde\(deny_unknown_fields\)\]\n", re.M)
# Any `#[serde(` attribute line still naming it afterwards (e.g. combined with other options).
DENY_UNKNOWN_LEFT_RE = re.compile(r"^[ \t]*#\[serde\(.*deny_unknown_fields", re.M)

# Fields the contract made required after Photon's 0.5.x baseline (protocol 7b61258 -> ab2f4ac), on
# a type Photon reads, whose Rust type is not an `Option`. A 0.5.x server omits them, so strict
# decoding would fail the whole response ("missing field"). Each entry gives the field a serde
# default so an old server still decodes. Narrow on purpose: add a row only with a ticket reason.
#
#   (struct, field, field type, default variant)
#
# * Session.kind (spec risk R3a, ACC-35): `play|parked`, added by amendment 39. A user-facing read
#   only ever returns `play`, and a pre-amendment server has no parked sessions, so `play` is the
#   correct reading of "absent". Owner alternative: declare 0.6 the minimum server and drop this row.
#
# The other fields that became required in that range (Session.launch_progress,
# Session.shared_home_app_id) are nullable, so typify already emits `Option<_>`, which serde treats
# as None when absent. AdminSession.kind and AdminApp.share_steam_library are admin-only types
# Photon does not read.
MISSING_FIELD_DEFAULTS = [("Session", "kind", "SessionKind", "Play")]


def apply_missing_field_defaults(source: str) -> str:
    for struct, field, field_type, variant in MISSING_FIELD_DEFAULTS:
        if f"impl ::std::default::Default for {field_type} {{" in source:
            # Already processed output: re-applying would stack a second `#[serde(default)]`.
            continue
        struct_match = re.search(r"^pub struct " + struct + r" \{\n.*?^\}\n", source, re.M | re.S)
        if struct_match is None:
            raise SystemExit(f"error: struct {struct} not found for a missing-field default")
        line = f"    pub {field}: {field_type},\n"
        body = struct_match.group(0)
        if body.count(line) != 1:
            raise SystemExit(f"error: {struct}.{field}: {field_type} not found exactly once")
        patched = body.replace(line, "    #[serde(default)]\n" + line)
        source = source[: struct_match.start()] + patched + source[struct_match.end():]
        default_impl = (
            f"impl ::std::default::Default for {field_type} {{\n"
            "    fn default() -> Self {\n"
            f"        Self::{variant}\n"
            "    }\n"
            "}\n"
        )
        anchor = f"impl ::std::fmt::Display for {field_type} {{\n"
        if source.count(anchor) != 1:
            raise SystemExit(f"error: Display impl for {field_type} not found exactly once")
        source = source.replace(anchor, default_impl + anchor)
    return source


def fallback_name(body: str) -> str:
    """`Unknown` unless the contract already spells a variant that way (e.g. `VerdictVerdict`)."""
    return "UnknownValue" if re.search(r"^    Unknown,$", body, re.M) else "Unknown"


def display_impl(name: str) -> re.Pattern[str]:
    return re.compile(
        r"impl ::std::fmt::Display for " + re.escape(name) + r" \{\n"
        r"    fn fmt\(&self, f: &mut ::std::fmt::Formatter<'_>\) -> ::std::fmt::Result \{\n"
        r"        match \*self \{\n"
        r"(?P<arms>(?:            Self::\w+ => f\.write_str\(\"[^\"]*\"\),\n)+)"
        r"        \}\n"
        r"    \}\n"
        r"\}\n"
    )


def main() -> int:
    if len(sys.argv) != 2:
        print("usage: postprocess-api.py <generated.rs>", file=sys.stderr)
        return 2
    path = sys.argv[1]
    with open(path, encoding="utf-8") as handle:
        source = handle.read()

    names: list[tuple[str, str]] = []

    def rewrite_enum(match: re.Match[str]) -> str:
        name = match.group("name")
        body = match.group("body")
        variant = fallback_name(body)
        names.append((name, variant))
        return (
            DERIVE
            + f"pub enum {name} {{\n"
            + body
            + UNKNOWN_DOC
            + "    #[serde(untagged)]\n"
            + f"    {variant}(::std::string::String),\n"
            + "}\n"
        )

    source, enum_count = ENUM_RE.subn(rewrite_enum, source)

    display_count = 0
    for name, variant in names:
        pattern = display_impl(name)

        def rewrite_display(match: re.Match[str]) -> str:
            return (
                f"impl ::std::fmt::Display for {name} {{\n"
                "    fn fmt(&self, f: &mut ::std::fmt::Formatter<'_>) -> ::std::fmt::Result {\n"
                "        match self {\n"
                + match.group("arms")
                + f"            Self::{variant}(value) => f.write_str(value),\n"
                "        }\n"
                "    }\n"
                "}\n"
            )

        source, replaced = pattern.subn(rewrite_display, source, count=1)
        display_count += replaced

    source, deny_count = DENY_UNKNOWN_RE.subn("", source)
    if DENY_UNKNOWN_LEFT_RE.search(source):
        print(
            "error: deny_unknown_fields remains on a serde attribute the post-processor does not "
            "recognise; the generator output changed shape",
            file=sys.stderr,
        )
        return 1
    source = apply_missing_field_defaults(source)

    if enum_count == 0:
        print("error: no generated string enums matched; the generator output changed shape",
              file=sys.stderr)
        return 1
    if display_count != enum_count:
        print(
            f"error: rewrote {enum_count} enums but only {display_count} Display impls",
            file=sys.stderr,
        )
        return 1

    with open(path, "w", encoding="utf-8") as handle:
        handle.write(source)

    print(
        f"additive decoding: {enum_count} string enums given an Unknown fallback, "
        f"{deny_count} deny_unknown_fields removed",
        file=sys.stderr,
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
