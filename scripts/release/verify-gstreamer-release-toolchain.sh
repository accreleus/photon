#!/usr/bin/env bash
# Verify that the native SDK and Homebrew bottle definitions match the reviewed release lock.
set -euo pipefail

# Formula metadata must come from the checked-out Homebrew/core commit, never the mutable API.
export HOMEBREW_NO_AUTO_UPDATE=1
export HOMEBREW_NO_INSTALL_FROM_API=1

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
LOCK="$REPO_ROOT/docs/licenses/gstreamer-macos-release-lock.json"
# shellcheck source=scripts/lib/gstreamer-lock.sh
source "$REPO_ROOT/scripts/lib/gstreamer-lock.sh"

expected_arch="$(jq -r '.architecture' "$LOCK")"
expected_xcode_version="$(jq -r '.xcode.version' "$LOCK")"
expected_xcode_build="$(jq -r '.xcode.build' "$LOCK")"
expected_core_commit="$(jq -r '.homebrew_core_commit' "$LOCK")"

if [[ "$(uname -m)" != "$expected_arch" ]]; then
    echo "ERROR: release architecture does not match the lock" >&2
    exit 1
fi

# The plain question first, in words: is every package of the runtime table installed at its locked
# version? The checks below compare two formulae, their revisions and bottles, and say only that
# something differs. PHOTON_ALLOW_GSTREAMER_DRIFT, the local gate's override, has no effect here.
TABLE="$REPO_ROOT/docs/licenses/gstreamer-macos-runtime.tsv"
if ! differences="$(gstreamer_lock_read "$LOCK" "$TABLE")" \
    || ! differences="$(gstreamer_lock_compare "$TABLE" "$(brew list --versions)")"; then
    while IFS= read -r difference; do
        if [[ "${GITHUB_ACTIONS:-}" == true ]]; then
            echo "::error::$difference."
        else
            echo "ERROR: $difference" >&2
        fi
    done <<<"$differences"
    echo "       A release bundles exactly the locked runtime: scripts/build/install-locked-gstreamer.sh" \
        "installs it. Nothing was built." >&2
    exit 1
fi

# PHOTON_SKIP_XCODE_CHECK: CI's macos-gstreamer job (ci.yml) reuses this script to gate its
# GStreamer/libnice pin against the release lock's `homebrew_core_commit`, but it uses whichever
# Xcode the hosted runner image selects, not the release-locked one (26.3/17C529). The Xcode check is
# release-provenance-specific, not part of the GStreamer/libnice pin this script otherwise
# verifies, so CI opts out of it explicitly rather than this script silently ignoring drift.
# release.yml never sets this and keeps the full check.
if [[ "${PHOTON_SKIP_XCODE_CHECK:-0}" != "1" ]]; then
    actual_xcode="$(xcodebuild -version)"
    if [[ "$(sed -n '1s/^Xcode //p' <<<"$actual_xcode")" != "$expected_xcode_version" ]] \
        || [[ "$(sed -n '2s/^Build version //p' <<<"$actual_xcode")" != "$expected_xcode_build" ]]; then
        echo "ERROR: selected Xcode does not match the release lock" >&2
        exit 1
    fi
else
    echo "==> PHOTON_SKIP_XCODE_CHECK=1: skipping Xcode version/build verification"
fi

core_repo="$(brew --repository homebrew/core)"
if [[ ! -d "$core_repo/.git" ]] \
    || [[ "$(git -C "$core_repo" rev-parse HEAD)" != "$expected_core_commit" ]]; then
    echo "ERROR: Homebrew/core is not at the release-lock commit" >&2
    exit 1
fi

for formula in gstreamer libnice-gstreamer; do
    expected_version="$(jq -r --arg formula "$formula" '.bottles[$formula].version' "$LOCK")"
    expected_revision="$(jq -r --arg formula "$formula" '.bottles[$formula].revision' "$LOCK")"
    expected_tag="$(jq -r --arg formula "$formula" '.bottles[$formula].tag' "$LOCK")"
    expected_sha="$(jq -r --arg formula "$formula" '.bottles[$formula].sha256' "$LOCK")"
    formula_json="$(brew info --json=v2 "$formula")"
    actual_version="$(jq -r '.formulae[0].versions.stable' <<<"$formula_json")"
    actual_revision="$(jq -r '.formulae[0].revision' <<<"$formula_json")"
    actual_sha="$(jq -r --arg tag "$expected_tag" \
        '.formulae[0].bottle.stable.files[$tag].sha256 // empty' <<<"$formula_json")"
    installed_version="$(jq -r '.formulae[0].installed[0].version // empty' <<<"$formula_json")"
    expected_installed="$expected_version"
    if [[ "$expected_revision" != "0" ]]; then
        expected_installed="${expected_version}_${expected_revision}"
    fi
    if [[ "$actual_version" != "$expected_version" ]] \
        || [[ "$actual_revision" != "$expected_revision" ]] \
        || [[ "$actual_sha" != "$expected_sha" ]] \
        || [[ "$installed_version" != "$expected_installed" ]]; then
        echo "ERROR: $formula does not match its locked formula, bottle, and installed version" >&2
        exit 1
    fi
done

if [[ "${PHOTON_SKIP_XCODE_CHECK:-0}" != "1" ]]; then
    echo "==> Xcode and GStreamer Homebrew artifacts match the release lock"
else
    echo "==> GStreamer Homebrew artifacts match the release lock (Xcode check skipped)"
fi
