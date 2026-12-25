#!/usr/bin/env bash
# Self-test of scripts/lib/gstreamer-lock.sh, the check that the installed media runtime is the one a
# release bundles, and of what uses it. A stand-in `brew` answers for the installed packages; nothing
# is installed or built. Needs jq and pkg-config.
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
# shellcheck source=scripts/lib/gstreamer-lock.sh
source "$REPO_ROOT/scripts/lib/gstreamer-lock.sh"
unset PHOTON_ALLOW_GSTREAMER_DRIFT GITHUB_ACTIONS

tmp="$(mktemp -d "${TMPDIR:-/tmp}/photon-gstreamer-lock.XXXXXX")"
trap 'rm -rf "$tmp"' EXIT
fail() { echo "ERROR: $*" >&2; [[ ! -s "$tmp/err" ]] || sed 's/^/    | /' "$tmp/err" >&2; exit 1; }

# The stand-in: `brew list --versions` prints the file; anything else is a question past the check.
mkdir "$tmp/bin"
printf '%s\n' '#!/bin/sh' "[ \"\$*\" = 'list --versions' ] && exec cat '$tmp/installed'" \
    'echo "past the version check" >&2; exit 9' >"$tmp/bin/brew"
chmod +x "$tmp/bin/brew"
PATH="$tmp/bin:$PATH"
installed() { printf '%s\n' "$@" >"$tmp/installed"; }

lock="$tmp/lock.json" table="$tmp/runtime.tsv"
sha="$(printf 'a%.0s' {1..64})"
write_lock() {
    cat >"$lock" <<JSON
{ "homebrew_core_commit": "0123456789abcdef0123456789abcdef01234567",
  "bottles": { "gstreamer": { "version": "$1", "revision": $2 },
               "libnice-gstreamer": { "version": "0.1.24", "revision": 0 } } }
JSON
}
write_lock 1.28.10 2
printf '%s\t%s\tX\thttps://example.invalid\t'"$sha"'\n' \
    gstreamer 1.28.10_2 libnice 0.1.24 libnice-gstreamer 0.1.24 openssl@4 4.1.1 srtp 2.8.3 >"$table"
sed -i.bak '1i\
# package	version
' "$table"
right=("gstreamer 1.28.10_2" "libnice 0.1.24" "libnice-gstreamer 0.1.24" "openssl@4 4.1.1" "srtp 2.8.3" "zlib 1.3")
gate() { gstreamer_lock_gate "$lock" "$table" >"$tmp/out" 2>"$tmp/err"; }
refuses() { # <what> <text its message must have>
    if gate; then fail "$1 passed"; fi
    grep -qF -- "$2" "$tmp/err" || fail "$1: the message does not say '$2'"
}

installed "${right[@]}"
gate || fail "the locked runtime was refused"
grep -q 'all 5 packages' "$tmp/out" || fail "the match does not say how many packages it compared"
[[ -z "$GSTREAMER_LOCK_DRIFT" ]] || fail "a match was reported as drift"

# Any row, any part of the version: an older and a newer version, a revision, another package's row,
# a missing package, and two installed versions of one.
installed "gstreamer 1.28.9" "${right[@]:1}"
refuses "an older GStreamer" "gstreamer is 1.28.9, the release lock has 1.28.10_2"
installed "gstreamer 1.28.10_3" "${right[@]:1}"
refuses "another revision" "gstreamer is 1.28.10_3, the release lock has 1.28.10_2"
installed "${right[@]:0:3}" "openssl@4 4.1.0" "srtp 2.8.1_1"
refuses "two other rows" "openssl@4 is 4.1.0, the release lock has 4.1.1"
grep -qF "srtp is 2.8.1_1, the release lock has 2.8.3" "$tmp/err" || fail "only the first difference is listed"
grep -qF "scripts/build/install-locked-gstreamer.sh" "$tmp/err" || fail "the message does not name the installer"
installed "${right[@]:0:2}" "${right[@]:3}"
refuses "a missing plugin package" "libnice-gstreamer is not installed, the release lock has 0.1.24"
installed "gstreamer 1.28.9 1.28.10_2" "${right[@]:1}"
refuses "two installed versions" "gstreamer is 1.28.9 1.28.10_2"

# The override passes, warns, and leaves a line for the summary; only as 1, and not in CI.
installed "gstreamer 1.28.9" "${right[@]:1:3}" "srtp 2.8.1_1"
PHOTON_ALLOW_GSTREAMER_DRIFT=1 gate || fail "the override did not pass"
grep -q WARNING "$tmp/err" || fail "the override did not warn"
[[ "$GSTREAMER_LOCK_DRIFT" == "2 package(s): gstreamer is 1.28.9,"*"; srtp is 2.8.1_1,"* ]] \
    || fail "no summary line for the override: '$GSTREAMER_LOCK_DRIFT'"
PHOTON_ALLOW_GSTREAMER_DRIFT=yes refuses "an override other than 1" "not the one Photon ships"
GITHUB_ACTIONS=true PHOTON_ALLOW_GSTREAMER_DRIFT=1 refuses "the override in CI" "no effect in GitHub Actions"

# What is not a different runtime is refused with its own message, override or not.
installed "${right[@]}"
export PHOTON_ALLOW_GSTREAMER_DRIFT=1
mv "$lock" "$lock.away"
refuses "a missing lock" "the release lock cannot be read"
echo '{}' >"$lock"
refuses "a lock without versions" "the release lock is malformed"
echo 'not json' >"$lock"
refuses "a lock that is not JSON" "the release lock is malformed"
write_lock 1.28.10 1
refuses "a lock the table contradicts" "disagree on gstreamer (the lock has 1.28.10_1)"
mv "$lock.away" "$lock"
cp "$table" "$table.good"
printf 'gstreamer\t1.28.10_2\n' >"$table"
refuses "a truncated table" "the runtime table is malformed"
for name in --force ../evil 'a b' Gstreamer 'x;y'; do
    { cat "$table.good"; printf '%s\t1.0\tX\thttps://example.invalid\t%s\n' "$name" "$sha"; } >"$table"
    refuses "a package named '$name'" "the runtime table is malformed"
done
: >"$table"
refuses "an empty table" "the runtime table is malformed"
mv "$table.good" "$table"
mkdir "$tmp/tools"
for tool in jq awk grep sed cat wc tr; do ln -s "$(command -v "$tool")" "$tmp/tools/$tool"; done
PATH="$tmp/tools" refuses "no Homebrew" "Homebrew is not installed"
cp "$tmp/bin/brew" "$tmp/tools/brew"
PATH="$tmp/tools" refuses "no pkg-config" "pkg-config is not installed"
unset PHOTON_ALLOW_GSTREAMER_DRIFT

# A table whose last line has no newline: that row counts like any other.
cp "$table" "$table.good"
printf '%s' "$(cat "$table.good")" >"$table"
installed "${right[@]:0:4}" "srtp 2.8.1_1"
refuses "a different package in an unterminated last row" "srtp is 2.8.1_1, the release lock has 2.8.3"
installed "${right[@]}"
gate || fail "a table without a final newline was refused"
mv "$table.good" "$table"

# The repository's own files: they can be read, and the staging script pins the lock's versions.
real_lock="$REPO_ROOT/docs/licenses/gstreamer-macos-release-lock.json"
real_table="$REPO_ROOT/docs/licenses/gstreamer-macos-runtime.tsv"
problem="$(gstreamer_lock_read "$real_lock" "$real_table")" || fail "$problem"
pin() { sed -n "s/^$1=\"\(.*\)\"\$/\1/p" "$REPO_ROOT/scripts/build/stage-gstreamer-macos.sh"; }
[[ "$(pin EXPECTED_GSTREAMER_VERSION)" == "$(jq -r '.bottles.gstreamer.version' "$real_lock")" \
    && "$(pin EXPECTED_LIBNICE_VERSION)" == "$(jq -r '.bottles["libnice-gstreamer"].version' "$real_lock")" ]] \
    || fail "stage-gstreamer-macos.sh pins other versions than the release lock"

# What a built app loads, by its own account. The first line is the app's real one
# (`probe_media_runtime` in core/src/media_gstreamer/apple.rs), checked against its source below.
probe() { # <libnice as the app says it> [release]
    printf '%s\n' "photon-gstreamer: runtime GStreamer 1.28.10 libnice 9.9.9" \
        "ok: GStreamer 1.28.10 (libnice $1): H.264 video, Opus audio, and the Metal presentation tail are ready" \
        >"$tmp/probe"
    PHOTON_RELEASE_STAGING="${2:-0}" gstreamer_lock_probe "$lock" "$tmp/probe" >"$tmp/out" 2>"$tmp/err"
}
write_lock 1.28.10 2
for release in 0 1; do
    probe 0.1.24 "$release" || fail "the locked libnice was refused (release $release)"
    [[ ! -s "$tmp/err" ]] || fail "the locked libnice was warned about"
    for other in 0.1.23 0.1.9 unknown ""; do
        if probe "$other" "$release"; then fail "libnice '$other' passed (release $release)"; fi
        grep -qF "the release lock has 0.1.24" "$tmp/err" || fail "libnice '$other': the message does not name the lock's"
    done
done
probe 0.1.25 || fail "a dev build with a newer libnice was refused"
grep -q '^WARNING: this DEV build loads libnice 0.1.25' "$tmp/err" || fail "a newer libnice in a dev build has no warning"
if probe 0.1.25 1; then fail "a release with a newer libnice passed"; fi
echo "error: no engine" >"$tmp/probe"
if gstreamer_lock_probe "$lock" "$tmp/probe" >"$tmp/out" 2>"$tmp/err"; then fail "a probe without a version passed"; fi
if gstreamer_lock_probe "$tmp/no-lock" "$tmp/probe" >"$tmp/out" 2>"$tmp/err"; then fail "a missing lock passed"; fi
grep -qF '"{} (libnice {}): {} video,' "$REPO_ROOT/core/src/media_gstreamer/apple.rs" \
    || fail "the app's probe line changed: update gstreamer_lock_probe and this test"

# The release's check names every difference before it asks brew anything else, and the local
# override does not reach it. The installer without --yes lists them and changes nothing.
awk -F '\t' '!/^#/ { print $1, $2 }' "$real_table" >"$tmp/locked"
if [[ "$(uname -m)" == arm64 ]]; then
    verify() {
        PHOTON_SKIP_XCODE_CHECK=1 PHOTON_ALLOW_GSTREAMER_DRIFT=1 GITHUB_ACTIONS=true \
            bash "$REPO_ROOT/scripts/release/verify-gstreamer-release-toolchain.sh" >"$tmp/err" 2>&1
    }
    sed 's/^srtp .*/srtp 1.0/' "$tmp/locked" >"$tmp/installed"
    if verify; then fail "the release check accepted another srtp"; fi
    grep -q '^::error::srtp is 1.0, the release lock has' "$tmp/err" || fail "the release check does not name srtp"
    cp "$tmp/locked" "$tmp/installed"
    verify || true
    grep -q 'past the version check' "$tmp/err" || fail "the release check stopped the locked runtime"
fi
sed 's/^srtp .*/srtp 1.0/' "$tmp/locked" >"$tmp/installed"
bash "$REPO_ROOT/scripts/build/install-locked-gstreamer.sh" >"$tmp/err" 2>&1 || fail "the installer failed without --yes"
if ! grep -q 'srtp is 1.0' "$tmp/err" || ! grep -q 'Nothing changed' "$tmp/err"; then
    fail "the installer without --yes does not list the difference and stop"
fi
# What it does with --yes: scripts/check/test-install-locked-gstreamer.sh.

echo "==> media runtime lock checks PASSED"
