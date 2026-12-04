#!/usr/bin/env bash

# Verify that Photon consumes one canonical Quasar Protocol revision.

set -euo pipefail

repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
cd "$repo_root"

fail() {
  echo "error: $*" >&2
  exit 1
}

read -r revision_label revision_sha extra < protocol.pin
[[ -n "${revision_label:-}" && -n "${revision_sha:-}" && -z "${extra:-}" ]] ||
  fail "protocol.pin must contain exactly: <revision-label> <full-commit-sha>"

[[ "$revision_sha" =~ ^[0-9a-f]{40}$ ]] ||
  fail "protocol.pin must record a full lowercase 40-character commit SHA"

gitlink_sha="$(git ls-files --stage -- protocol | awk '{print $2}')"
[[ "$gitlink_sha" == "$revision_sha" ]] ||
  fail "indexed protocol gitlink ($gitlink_sha) does not match protocol.pin ($revision_sha)"

[[ -f protocol/openapi.yaml ]] ||
  fail "protocol submodule is not initialized; run git submodule update --init --recursive"

checkout_sha="$(git -C protocol rev-parse HEAD)"
[[ "$checkout_sha" == "$revision_sha" ]] ||
  fail "protocol checkout ($checkout_sha) does not match protocol.pin ($revision_sha)"

if tag_sha="$(git -C protocol rev-parse --verify "refs/tags/$revision_label^{commit}" 2>/dev/null)"; then
  [[ "$tag_sha" == "$revision_sha" ]] ||
    fail "protocol revision label $revision_label points to $tag_sha, not $revision_sha"
else
  expected_label="git-${revision_sha:0:7}"
  [[ "$revision_label" == "$expected_label" ]] ||
    fail "untagged protocol revision must use label $expected_label, found $revision_label"
fi

grep -Fq "pub const CONTRACT_VERSION: &str = \"$revision_label\";" core/src/lib.rs ||
  fail "core CONTRACT_VERSION does not match protocol revision label $revision_label"

[[ ! -e contracts/openapi.yaml && ! -e contracts/openapi.pin ]] ||
  fail "duplicate OpenAPI snapshot exists; generate only from the canonical protocol submodule"

echo "protocol revision: $revision_label ($revision_sha)"
echo "canonical OpenAPI: protocol/openapi.yaml"
