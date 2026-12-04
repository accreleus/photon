#!/usr/bin/env python3
"""Extract `components.schemas` from an OpenAPI 3.1 document into a standalone
JSON Schema 2020-12 document (`{"$schema": ..., "$defs": {...}}`) that `cargo typify`
(Oxide's typify-cli, https://github.com/oxidecomputer/typify) can consume directly.

`cargo typify` speaks JSON Schema, not the OpenAPI envelope, so this rewrite step is
the bridge: it lifts `components/schemas/*` into `$defs/*` and rewrites internal
`$ref`s from `#/components/schemas/X` to `#/$defs/X` accordingly. See
docs/spec/adr-0001-openapi-codegen.md for why this indirection is needed.

Usage: extract-openapi-schemas.py <openapi.yaml> <out-schemas.json>
"""
import json
import re
import sys

try:
    import yaml
except ImportError:
    sys.stderr.write(
        "error: PyYAML is required (pip install pyyaml, or use a venv).\n"
    )
    sys.exit(1)


SYMBOLIC_ENUM_NAMES = {
    ">=": "GreaterThanOrEqual",
    "<=": "LessThanOrEqual",
    ">": "GreaterThan",
    "<": "LessThan",
    "==": "Equal",
}


def rust_type_component(value):
    """Return a deterministic PascalCase component suitable for a Rust type hint."""
    words = re.findall(r"[A-Za-z0-9]+", value)
    return "".join(word[:1].upper() + word[1:] for word in words)


def rewrite_refs(node, path=(), generated_defs=None, existing_defs=frozenset()):
    """Rewrite OpenAPI refs and adapt enums cargo-typify cannot name safely.

    Typify 0.7.0 derives Rust variant identifiers from serialized enum values. Purely
    symbolic comparison operators all sanitize to the same identifier, causing the
    generator to panic. Represent those enums as an untagged union of named, exact-match
    string types. The wire values remain unchanged and generated deserializers validate
    them through the anchored pattern and length constraints.
    """
    if generated_defs is None:
        generated_defs = {}

    if isinstance(node, dict):
        enum_values = node.get("enum")
        if (
            node.get("type") == "string"
            and isinstance(enum_values, list)
            and len(enum_values) > 1
            and all(value in SYMBOLIC_ENUM_NAMES for value in enum_values)
        ):
            base_name = "".join(rust_type_component(component) for component in path)
            alternatives = []
            for value in enum_values:
                definition_name = f"{base_name}{SYMBOLIC_ENUM_NAMES[value]}"
                if definition_name in existing_defs or definition_name in generated_defs:
                    raise ValueError(
                        f"generated symbolic-enum definition collides: {definition_name}"
                    )
                generated_defs[definition_name] = {
                    "type": "string",
                    "const": value,
                    "pattern": f"^{re.escape(value)}$",
                    "minLength": len(value),
                    "maxLength": len(value),
                }
                alternatives.append({"$ref": f"#/$defs/{definition_name}"})

            rewritten = {
                key: rewrite_refs(value, path, generated_defs, existing_defs)
                for key, value in node.items()
                if key not in {"type", "enum"}
            }
            rewritten["oneOf"] = alternatives
            return rewritten

        out = {}
        for k, v in node.items():
            if k == "$ref" and isinstance(v, str) and v.startswith("#/components/schemas/"):
                out[k] = v.replace("#/components/schemas/", "#/$defs/")
            elif k == "properties" and isinstance(v, dict):
                out[k] = {
                    property_name: rewrite_refs(
                        property_schema,
                        (*path, property_name),
                        generated_defs,
                        existing_defs,
                    )
                    for property_name, property_schema in v.items()
                }
            elif k == "items":
                out[k] = rewrite_refs(v, (*path, "Item"), generated_defs, existing_defs)
            elif k in {"oneOf", "anyOf", "allOf"} and isinstance(v, list):
                out[k] = [
                    rewrite_refs(
                        variant,
                        (*path, f"Variant{index + 1}"),
                        generated_defs,
                        existing_defs,
                    )
                    for index, variant in enumerate(v)
                ]
            else:
                out[k] = rewrite_refs(v, path, generated_defs, existing_defs)
        return out
    if isinstance(node, list):
        return [rewrite_refs(v, path, generated_defs, existing_defs) for v in node]
    return node


def main():
    if len(sys.argv) != 3:
        sys.stderr.write(f"usage: {sys.argv[0]} <openapi.yaml> <out-schemas.json>\n")
        sys.exit(2)
    spec_path, out_path = sys.argv[1], sys.argv[2]

    with open(spec_path) as f:
        spec = yaml.safe_load(f)

    openapi_version = spec.get("openapi", "")
    if not openapi_version.startswith("3.1"):
        sys.stderr.write(
            f"warning: expected OpenAPI 3.1.x, found '{openapi_version}' — "
            "typify targets the JSON-Schema-2020-12 dialect 3.1 uses; 3.0 specs "
            "(nullable: true, no type-arrays) may generate incorrect Option<T> handling.\n"
        )

    schemas = spec.get("components", {}).get("schemas", {})
    if not schemas:
        sys.stderr.write("error: no components.schemas found in the spec\n")
        sys.exit(1)

    generated_defs = {}
    existing_defs = frozenset(schemas)
    rewritten_schemas = {
        name: rewrite_refs(schema, (name,), generated_defs, existing_defs)
        for name, schema in schemas.items()
    }
    rewritten_schemas.update(generated_defs)

    doc = {
        "$schema": "https://json-schema.org/draft/2020-12/schema",
        "$defs": rewritten_schemas,
    }
    with open(out_path, "w") as f:
        json.dump(doc, f, indent=2)

    sys.stderr.write(f"extracted {len(schemas)} schemas -> {out_path}\n")


if __name__ == "__main__":
    main()
