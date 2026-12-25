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

Three further rules run in the same pass:

* **Unknown struct fields are ignored (ACC-35 / P06-009, #277).** typify emits
  `#[serde(deny_unknown_fields)]` on every object whose schema says `additionalProperties: false`.
  The contract adds response fields additively, so on a response that attribute turns any new
  server field into a decode failure. Every occurrence is removed. Request bodies lose it too, which
  is harmless: Photon only serializes them.
* **Documented missing-field defaults (ACC-35 / R3a).** See `MISSING_FIELD_DEFAULTS`: the one
  place where a field the contract now requires is still decoded when a pre-0.6 server omits it.
* **A malformed budget is "no bound" (#240).** See `apply_lenient_budgets`: every field of
  `SessionBudgets` becomes an `Option`, `Some` only for a positive integer, so a budget can never
  make a session undecodable.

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


# The struct whose every field is a server clock in whole seconds, and the types typify gives them.
BUDGETS_STRUCT = "SessionBudgets"
BUDGET_TYPE = "::std::num::NonZeroU64"
OPTIONAL_BUDGET_TYPE = f"::std::option::Option<{BUDGET_TYPE}>"
BUDGET_DECODER = "lenient_budget_s"
SKIP_NONE = 'skip_serializing_if = "::std::option::Option::is_none"'
BUDGET_FIELD_RE = re.compile(
    r"(?P<attrs>(?:    #\[[^\n]*\]\n)*)    pub (?P<name>\w+): (?P<type>[^\n]+),\n"
)
BUDGET_DECODER_FN = f"""
#[doc = r" Decodes one `{BUDGETS_STRUCT}` field: a positive integer, else `None` (no bound)."]
#[doc = r" Added by `scripts/codegen/postprocess-api.py` (#240)."]
fn {BUDGET_DECODER}<'de, D>(
    deserializer: D,
) -> ::std::result::Result<{OPTIONAL_BUDGET_TYPE}, D::Error>
where
    D: ::serde::Deserializer<'de>,
{{
    let value = <::serde_json::Value as ::serde::Deserialize>::deserialize(deserializer)?;
    Ok(value.as_u64().and_then({BUDGET_TYPE}::new))
}}
"""


def apply_lenient_budgets(source: str) -> str:
    """Decode every `SessionBudgets` field as a positive integer or "no bound" (#240).

    The contract says a budget is an integer >= 1 (or null), and typify renders that as
    `NonZeroU64`. Control planes before 0.6.9 serve `reveal_cap_s: 0` when the host's Steam reveal
    cap is off, and that one 0 made the whole session undecodable. A budget only times the client's
    copy of a server clock, so a bad one is worth ignoring and never worth losing a session over.

    For every field, so also for one a later contract adds:

    * the type becomes `Option<NonZeroU64>` (in the builder too), required or not;
    * it decodes through `lenient_budget_s`: a positive integer is `Some`; 0, a negative, a
      fraction, a string, a boolean, an array, an object, null and an absent field are `None`.

    What to use instead of a missing bound is the reader's decision, not made here. A field that is
    not an integer budget stops the generator, so nobody adds one that is silently strict.
    """
    if f"fn {BUDGET_DECODER}<" in source:
        return source  # Already processed output.
    struct = re.search(
        r"^pub struct " + BUDGETS_STRUCT + r" \{\n(?P<body>.*?)^\}\n", source, re.M | re.S
    )
    if struct is None:
        raise SystemExit(f"error: struct {BUDGETS_STRUCT} not found for the lenient budgets")

    required: list[str] = []

    def rewrite_field(match: re.Match[str]) -> str:
        name, field_type = match.group("name"), match.group("type")
        if field_type not in (BUDGET_TYPE, OPTIONAL_BUDGET_TYPE):
            raise SystemExit(f"error: {BUDGETS_STRUCT}.{name} is {field_type}, not a budget")
        if field_type == BUDGET_TYPE:
            required.append(name)
        attrs = match.group("attrs")
        optional = f"    #[serde(default, {SKIP_NONE})]\n"
        options = f'default, deserialize_with = "{BUDGET_DECODER}"'
        if optional in attrs:
            attrs = attrs.replace(optional, "")
            options += f", {SKIP_NONE}"
        if "#[serde(" in attrs:
            raise SystemExit(f"error: {BUDGETS_STRUCT}.{name} has an unexpected serde attribute")
        return f"{attrs}    #[serde({options})]\n    pub {name}: {OPTIONAL_BUDGET_TYPE},\n"

    body = struct.group("body")
    patched, count = BUDGET_FIELD_RE.subn(rewrite_field, body)
    if count == 0 or count != len(re.findall(r"^    pub ", body, re.M)):
        raise SystemExit(f"error: {BUDGETS_STRUCT} has a field the lenient rule cannot read")
    source = source[: struct.start("body")] + patched + source[struct.end("body"):]

    # The builder mirrors the struct's field types.
    start = source.find(f"    pub struct {BUDGETS_STRUCT} {{\n")
    end = source.find(f"    impl ::std::convert::From<super::{BUDGETS_STRUCT}>", start)
    if start < 0 or end < 0:
        raise SystemExit(f"error: the {BUDGETS_STRUCT} builder was not found")
    builder = source[start:end]
    for name in required:
        for shape in (
            rf"(\b{name}: ::std::result::Result<\s*){BUDGET_TYPE}(,)",
            rf"(pub fn {name}<T>\([^)]*\) -> Self\s+where\s+"
            rf"T: ::std::convert::TryInto<){BUDGET_TYPE}(>)",
        ):
            builder, replaced = re.subn(shape, rf"\g<1>{OPTIONAL_BUDGET_TYPE}\g<2>", builder)
            if replaced != 1:
                raise SystemExit(f"error: {BUDGETS_STRUCT}.{name} not found once in the builder")
    return source[:start] + builder + source[end:] + BUDGET_DECODER_FN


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
    source = apply_lenient_budgets(source)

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
