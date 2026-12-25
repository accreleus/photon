#!/usr/bin/env bash
# Self-test of scripts/lib/gstreamer-lock.sh, the gate's check that the development GStreamer is
# the release lock's. Needs jq; installs and builds nothing.
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
# shellcheck source=scripts/lib/gstreamer-lock.sh
source "$REPO_ROOT/scripts/lib/gstreamer-lock.sh"
unset PHOTON_ALLOW_GSTREAMER_DRIFT

tmp="$(mktemp -d "${TMPDIR:-/tmp}/photon-gstreamer-lock.XXXXXX")"
trap 'rm -rf "$tmp"' EXIT
lock="$tmp/lock.json"
cat >"$lock" <<'JSON'
{ "homebrew_core_commit": "0123abcd",
  "bottles": { "gstreamer": { "version": "1.28.10" }, "libnice-gstreamer": { "version": "0.1.24" } } }
JSON

fail() { echo "ERROR: $*" >&2; exit 1; }

gstreamer_lock_gate "$lock" 1.28.10 0.1.24 >/dev/null || fail "the locked versions were refused"
[[ -z "$GSTREAMER_LOCK_DRIFT" ]] || fail "a match was reported as drift"

# Older, newer (a string comparison would call 1.28.9 the newer one), prefix, and nothing at all.
for version in 1.28.9 1.28.11 1.30.0 1.28.1 ""; do
    if gstreamer_lock_gate "$lock" "$version" 0.1.24 >/dev/null 2>"$tmp/err"; then
        fail "GStreamer '$version' passed against a 1.28.10 lock"
    fi
    grep -q 'the release lock is 1.28.10' "$tmp/err" || fail "the message does not name the lock's version"
    grep -q '0123abcd' "$tmp/err" || fail "the message does not name the locked homebrew/core commit"
done
if gstreamer_lock_gate "$lock" 1.28.10 0.1.23 >/dev/null 2>"$tmp/err"; then
    fail "another libnice passed"
fi
grep -q 'libnice 0.1.23' "$tmp/err" || fail "the message does not name libnice"

# The override passes, warns, and leaves a line for the summary.
PHOTON_ALLOW_GSTREAMER_DRIFT=1 gstreamer_lock_gate "$lock" 1.28.9 0.1.23 >/dev/null 2>"$tmp/err" \
    || fail "the override did not pass"
grep -q WARNING "$tmp/err" || fail "the override did not warn"
[[ "$GSTREAMER_LOCK_DRIFT" == *"GStreamer 1.28.9"*"; libnice 0.1.23"* ]] \
    || fail "no summary line for the override: '$GSTREAMER_LOCK_DRIFT'"
if PHOTON_ALLOW_GSTREAMER_DRIFT=yes gstreamer_lock_gate "$lock" 1.28.9 0.1.24 >/dev/null 2>&1; then
    fail "an override other than 1 passed"
fi

# An unreadable lock is a failure, not a match.
echo '{}' >"$tmp/empty.json"
if gstreamer_lock_gate "$tmp/empty.json" "" "" >/dev/null 2>&1; then
    fail "a lock without versions passed"
fi

# The staging script's pins are the lock's.
staging="$REPO_ROOT/scripts/build/stage-gstreamer-macos.sh"
pin() { sed -n "s/^$1=\"\(.*\)\"\$/\1/p" "$staging"; }
gstreamer_lock_compare "$REPO_ROOT/docs/licenses/gstreamer-macos-release-lock.json" \
    "$(pin EXPECTED_GSTREAMER_VERSION)" "$(pin EXPECTED_LIBNICE_VERSION)" \
    || fail "stage-gstreamer-macos.sh pins other versions than the release lock"

# The release's toolchain check refuses another version by name, before any other brew question, and
# the local gate's override does not reach it. A stand-in `brew` answers for the installed versions.
if [[ "$(uname -m)" == arm64 ]]; then
    mkdir "$tmp/bin"
    # shellcheck disable=SC2016 # expanded by the stand-in
    printf '%s\n' '#!/bin/sh' '[ "$1 $2" = "list --versions" ] || { echo "past the version check" >&2; exit 9; }' \
        '[ "$3" = gstreamer ] && echo "gstreamer $FAKE_GSTREAMER" || echo "$3 $FAKE_LIBNICE"' >"$tmp/bin/brew"
    chmod +x "$tmp/bin/brew"
    verify() {
        PATH="$tmp/bin:$PATH" FAKE_GSTREAMER="$1" FAKE_LIBNICE="$2" PHOTON_SKIP_XCODE_CHECK=1 \
            PHOTON_ALLOW_GSTREAMER_DRIFT=1 GITHUB_ACTIONS=true \
            bash "$REPO_ROOT/scripts/release/verify-gstreamer-release-toolchain.sh" >"$tmp/err" 2>&1
    }
    verify 1.0.0_3 "$(pin EXPECTED_LIBNICE_VERSION)" && fail "the release check accepted GStreamer 1.0.0"
    grep -q '^::error::GStreamer 1.0.0 is installed, the release lock is' "$tmp/err" \
        || fail "the release check does not name the versions: $(cat "$tmp/err")"
    verify "$(pin EXPECTED_GSTREAMER_VERSION)_2" "$(pin EXPECTED_LIBNICE_VERSION)" || true
    grep -q 'past the version check' "$tmp/err" \
        || fail "the release check stopped the locked versions: $(cat "$tmp/err")"
fi

echo "==> GStreamer lock checks PASSED"
