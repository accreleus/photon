#!/usr/bin/env bash
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
VALIDATOR="$REPO_ROOT/scripts/release/validate-gstreamer-compliance.sh"
RUNTIME_MANIFEST="$REPO_ROOT/docs/licenses/gstreamer-macos-runtime.tsv"
RELEASE_LOCK="$REPO_ROOT/docs/licenses/gstreamer-macos-release-lock.json"
TMP_DIR="$(mktemp -d -t photon-compliance.XXXXXX)"
trap 'rm -rf "$TMP_DIR"' EXIT

manifest_sha256="$(shasum -a 256 "$RUNTIME_MANIFEST" | awk '{print $1}')"
release_lock_sha256="$(shasum -a 256 "$RELEASE_LOCK" | awk '{print $1}')"
example_manifest_sha256="$(jq -r '.runtime_manifest_sha256' \
    "$REPO_ROOT/docs/licenses/gstreamer-macos-compliance-approval.example.json")"
if [[ "$example_manifest_sha256" != "$manifest_sha256" ]]; then
    echo "ERROR: compliance approval example does not match the runtime manifest" >&2
    exit 1
fi
example_release_lock_sha256="$(jq -r '.release_lock_sha256' \
    "$REPO_ROOT/docs/licenses/gstreamer-macos-compliance-approval.example.json")"
if [[ "$example_release_lock_sha256" != "$release_lock_sha256" ]]; then
    echo "ERROR: compliance approval example does not match the release lock" >&2
    exit 1
fi

jq -n \
    --arg manifest_sha256 "$manifest_sha256" \
    --arg release_lock_sha256 "$release_lock_sha256" '{
    status: "approved",
    gstreamer_version: "1.28.10",
    libnice_version: "0.1.24",
    runtime_manifest_sha256: $manifest_sha256,
    release_lock_sha256: $release_lock_sha256,
    reviewer: "Test Reviewer",
    approved_at: "2026-09-03T00:00:00Z",
    distribution_scope: "public_worldwide",
    distribution_regions: ["worldwide"]
}' > "$TMP_DIR/valid.json"

"$VALIDATOR" "$TMP_DIR/valid.json" >/dev/null

jq '.status = "pending"' "$TMP_DIR/valid.json" > "$TMP_DIR/pending.json"
if "$VALIDATOR" "$TMP_DIR/pending.json" >/dev/null 2>&1; then
    echo "ERROR: pending approval was accepted" >&2
    exit 1
fi

jq '.runtime_manifest_sha256 = "stale"' "$TMP_DIR/valid.json" > "$TMP_DIR/stale.json"
if "$VALIDATOR" "$TMP_DIR/stale.json" >/dev/null 2>&1; then
    echo "ERROR: stale runtime manifest approval was accepted" >&2
    exit 1
fi

jq '.distribution_scope = "regional" | .distribution_regions = ["AU"]' \
    "$TMP_DIR/valid.json" > "$TMP_DIR/regional.json"
if "$VALIDATOR" "$TMP_DIR/regional.json" >/dev/null 2>&1; then
    echo "ERROR: region-limited approval authorized a public GitHub release" >&2
    exit 1
fi

if "$VALIDATOR" "$TMP_DIR/missing.json" >/dev/null 2>&1; then
    echo "ERROR: missing approval was accepted" >&2
    exit 1
fi

echo "==> GStreamer compliance approval checks PASSED"

# The licence texts of the staged runtime: the SBOM generator and the bundle check, run against a
# made-up Homebrew and app.
python3 -B "$REPO_ROOT/scripts/release/test_runtime_notices.py"
echo "==> runtime licence text checks PASSED"

# The notices of the Rust crates. These tests need only Python's standard library: no Rust, no network.
for test in test_embedded_notices test_rust_std test_notice_sweep test_check_third_party_notices test_third_party_notices; do
    python3 -B "$REPO_ROOT/scripts/release/$test.py"
done
echo "==> Rust crate notice checks PASSED"
