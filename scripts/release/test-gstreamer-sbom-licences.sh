#!/usr/bin/env bash
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
# shellcheck source=scripts/release/generate-gstreamer-sbom.sh
source "$REPO_ROOT/scripts/release/generate-gstreamer-sbom.sh"

TMP_DIR="$(mktemp -d -t photon-sbom-licences.XXXXXX)"
trap 'rm -rf "$TMP_DIR"' EXIT

assert_eq() {
    local label="$1" expected="$2" actual="$3"
    if [[ "$actual" != "$expected" ]]; then
        echo "ERROR: $label: expected $(printf '%q' "$expected"), got $(printf '%q' "$actual")" >&2
        exit 1
    fi
}

# Only LICENSE (American spelling): found.
mkdir -p "$TMP_DIR/american"
touch "$TMP_DIR/american/LICENSE"
assert_eq "LICENSE" "$TMP_DIR/american/LICENSE" "$(licence_texts "$TMP_DIR/american")"

# Only COPYING.LIB: found.
mkdir -p "$TMP_DIR/copying"
touch "$TMP_DIR/copying/COPYING.LIB"
assert_eq "COPYING.LIB" "$TMP_DIR/copying/COPYING.LIB" "$(licence_texts "$TMP_DIR/copying")"

# share/doc/x/LICENSE.txt at depth <= 5 (depth 4): found.
mkdir -p "$TMP_DIR/depth-ok/share/doc/x"
touch "$TMP_DIR/depth-ok/share/doc/x/LICENSE.txt"
assert_eq "depth <= 5" "$TMP_DIR/depth-ok/share/doc/x/LICENSE.txt" "$(licence_texts "$TMP_DIR/depth-ok")"

# LICENSE.txt at depth > 5 (depth 6): not found (keeps -maxdepth 5).
mkdir -p "$TMP_DIR/depth-too-deep/share/doc/x/y/z"
touch "$TMP_DIR/depth-too-deep/share/doc/x/y/z/LICENSE.txt"
assert_eq "depth > 5" "" "$(licence_texts "$TMP_DIR/depth-too-deep")"

# A directory named LICENSE with no files: not found (keeps -type f; precedence guard).
mkdir -p "$TMP_DIR/dir-only/LICENSE"
assert_eq "directory named LICENSE" "" "$(licence_texts "$TMP_DIR/dir-only")"

# No licence file: empty output.
mkdir -p "$TMP_DIR/empty"
touch "$TMP_DIR/empty/README.md"
assert_eq "no licence file" "" "$(licence_texts "$TMP_DIR/empty")"

# Only LICENCE.md (British spelling, e.g. Homebrew pcre2 10.50): found.
mkdir -p "$TMP_DIR/british"
touch "$TMP_DIR/british/LICENCE.md"
assert_eq "British LICENCE.md" "$TMP_DIR/british/LICENCE.md" "$(licence_texts "$TMP_DIR/british")"

echo "==> GStreamer SBOM licence finder checks PASSED"
