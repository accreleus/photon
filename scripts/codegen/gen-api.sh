#!/usr/bin/env bash
# Generate Rust models from the canonical, pinned Quasar Protocol OpenAPI 3.1 contract via
# `cargo typify` (Oxide's typify-cli). See docs/spec/adr-0001-openapi-codegen.md for the tool
# evaluation and why typify won over openapi-generator and progenitor.
#
# Usage:
#   scripts/codegen/gen-api.sh [output-path]
#
#   output-path  Where to write the generated Rust module.
#                Defaults to core/src/api/generated.rs.
#
# The raw typify output is then post-processed by `scripts/codegen/postprocess-api.py` (additive decoding,
# POL-07) and re-formatted with rustfmt. Both steps are deterministic, so the CI no-diff gate
# regenerates byte-identical output.
#
# Requires: python3 + PyYAML (schema extraction), `cargo typify` 0.7.0, rustfmt.

set -euo pipefail

repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"

if [[ $# -gt 1 ]]; then
  echo "usage: $0 [output-path]" >&2
  exit 2
fi

spec_path="$repo_root/protocol/openapi.yaml"
output_path="${1:-"$repo_root/core/src/api/generated.rs"}"

if [[ ! -f "$spec_path" ]]; then
  echo "error: OpenAPI spec not found at: $spec_path" >&2
  echo "  initialize the canonical protocol submodule:" >&2
  echo "    git submodule update --init --recursive" >&2
  exit 1
fi

if ! typify_version="$(cargo typify --version 2>/dev/null)"; then
  echo "error: cargo-typify not found." >&2
  echo "  install with: cargo install cargo-typify --version 0.7.0 --locked" >&2
  exit 1
fi

if [[ "$typify_version" != "cargo-typify 0.7.0" ]]; then
  echo "error: cargo-typify 0.7.0 is required; found: $typify_version" >&2
  echo "  install with: cargo install cargo-typify --version 0.7.0 --locked --force" >&2
  exit 1
fi

if ! python3 -c 'import yaml' >/dev/null 2>&1; then
  echo "error: PyYAML not found. Install with: pip install pyyaml (or use a venv)." >&2
  exit 1
fi

schemas_dir="$(mktemp -d -t quasar-openapi-schemas.XXXXXX)"
schemas_json="$schemas_dir/schemas.json"
cleanup() {
  rm -f "$schemas_json"
  rmdir "$schemas_dir"
}
trap cleanup EXIT

echo "extracting components.schemas from $spec_path" >&2
python3 "$repo_root/scripts/codegen/extract-openapi-schemas.py" "$spec_path" "$schemas_json"

mkdir -p "$(dirname "$output_path")"
echo "generating Rust models -> $output_path" >&2
cargo typify "$schemas_json" -o "$output_path"

# NCR-19/POL-07: typify renders every `type: string, enum: [...]` as a closed Rust enum, so one new
# server-side value would make a whole response undecodable. Add the additive `Unknown(String)`
# fallback and re-format, so the committed artifact is what the CI no-diff gate reproduces.
echo "checking the post-processor" >&2
python3 "$repo_root/scripts/codegen/test_postprocess_api.py" >/dev/null 2>&1 || {
  echo "error: scripts/codegen/test_postprocess_api.py failed; run it directly for details." >&2
  exit 1
}

echo "applying additive-decoding post-processing" >&2
python3 "$repo_root/scripts/codegen/postprocess-api.py" "$output_path"
rustfmt --edition 2021 "$output_path"

echo "done." >&2
