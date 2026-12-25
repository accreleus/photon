#!/usr/bin/env bash
# Validate the external approval that authorizes public redistribution of the pinned
# macOS GStreamer runtime. This script validates evidence; it never creates approval.
set -euo pipefail

if [[ $# -ne 1 ]]; then
    echo "usage: $0 <approval.json>" >&2
    exit 2
fi

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
APPROVAL="$1"
RUNTIME_MANIFEST="$REPO_ROOT/docs/licenses/gstreamer-macos-runtime.tsv"
RELEASE_LOCK="$REPO_ROOT/docs/licenses/gstreamer-macos-release-lock.json"

if [[ ! -f "$APPROVAL" ]]; then
    echo "ERROR: GStreamer redistribution approval does not exist: $APPROVAL" >&2
    exit 1
fi

expected_manifest_sha256="$(shasum -a 256 "$RUNTIME_MANIFEST" | awk '{print $1}')"
expected_release_lock_sha256="$(shasum -a 256 "$RELEASE_LOCK" | awk '{print $1}')"
if ! jq -e \
    --arg manifest_sha256 "$expected_manifest_sha256" \
    --arg release_lock_sha256 "$expected_release_lock_sha256" '
    .status == "approved" and
    .gstreamer_version == "1.28.10" and
    .libnice_version == "0.1.24" and
    .runtime_manifest_sha256 == $manifest_sha256 and
    .release_lock_sha256 == $release_lock_sha256 and
    (.reviewer | type == "string" and length > 0) and
    (.approved_at | type == "string" and length > 0) and
    .distribution_scope == "public_worldwide" and
    (.distribution_regions | type == "array" and length > 0) and
    all(.distribution_regions[]; type == "string" and length > 0) and
    (.distribution_regions | index("worldwide") != null)
' "$APPROVAL" >/dev/null; then
    echo "ERROR: GStreamer redistribution approval is absent, incomplete, or does not match the pinned runtime" >&2
    exit 1
fi

echo "==> GStreamer redistribution approval matches the pinned runtime manifest"
