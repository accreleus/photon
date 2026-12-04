#!/usr/bin/env bash
# scripts/release/test-package-macos-layout.sh — asserts a produced Photon.app matches the
# post-refactor/apple-shared-dedup (#144) bundle layout: no standalone
# libquasar_client_core.dylib (the core is statically linked into the executable via the
# apple-shared xcframework now), the full staged GStreamer plugin set present, and the main
# binary's load commands free of /opt/homebrew or absolute worktree paths.
#
#   scripts/release/test-package-macos-layout.sh <Photon.app>
#
# Run this against any produced bundle -- scripts/release/package-macos.sh's real output, or (since it
# needs no signing identity) scripts/dev/dev-app.sh's -- both stage the runtime with the same
# scripts/build/stage-gstreamer-macos.sh, which is also this test's plugin-manifest source: the
# `plugins=(...)` array in that script is read directly, not duplicated here, so this test
# cannot drift from what actually gets staged.
set -euo pipefail

if [[ $# -ne 1 ]]; then
    echo "usage: $0 <Photon.app>" >&2
    exit 2
fi

APP_BUNDLE="$1"
REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
STAGE_SCRIPT="$REPO_ROOT/scripts/build/stage-gstreamer-macos.sh"
# shellcheck source=scripts/lib/macos-bundle-rpath.sh
source "$REPO_ROOT/scripts/lib/macos-bundle-rpath.sh"

[[ -d "$APP_BUNDLE" ]] || { echo "ERROR: $APP_BUNDLE does not exist" >&2; exit 1; }

fail() {
    echo "FAIL: $1" >&2
    exit 1
}

echo "==> testing bundle layout: $APP_BUNDLE"

# ── 1. No standalone libquasar_client_core.dylib ────────────────────────────────────────
echo "--> no standalone libquasar_client_core.dylib"
if find "$APP_BUNDLE" -name 'libquasar_client_core.dylib' | grep -q .; then
    fail "$APP_BUNDLE still contains libquasar_client_core.dylib -- the core should be statically linked (refactor/apple-shared-dedup, #144), not staged as a standalone dylib"
fi
echo "    OK"

# ── 2. The full staged plugin set from stage-gstreamer-macos.sh's own manifest ─────────────
echo "--> staged plugin set matches stage-gstreamer-macos.sh's manifest"
PLUGIN_DEST="$APP_BUNDLE/Contents/PlugIns/gstreamer"
[[ -d "$PLUGIN_DEST" ]] || fail "$PLUGIN_DEST does not exist"

# Extract the plugins=(...) array verbatim: everything between the opening and the matching
# closing paren, stripped of comments and blank lines. This is deliberately not a hardcoded
# duplicate list -- see the header comment.
#
# Plain `while read`, not `mapfile`/`readarray`: the latter needs bash 4+, and macOS ships bash
# 3.2 as /usr/bin/env bash's resolution -- this has to run there unmodified (same fix as
# scripts/dev/rig-dev-login.sh's identity-cache parsing).
MANIFEST_PLUGINS=()
while IFS= read -r plugin; do
    MANIFEST_PLUGINS+=("$plugin")
done < <(
    sed -n '/^plugins=(/,/^)/p' "$STAGE_SCRIPT" \
        | sed '1d;$d' \
        | sed 's/#.*//' \
        | tr -d ' \t' \
        | grep -v '^$'
)
[[ ${#MANIFEST_PLUGINS[@]} -gt 0 ]] || fail "could not extract a plugins=(...) manifest from $STAGE_SCRIPT"

MISSING=0
for plugin in "${MANIFEST_PLUGINS[@]}"; do
    if [[ ! -f "$PLUGIN_DEST/$plugin" ]]; then
        echo "ERROR: manifest plugin missing from staged bundle: $plugin" >&2
        MISSING=1
    fi
done
# libgstnice.dylib and the gst-plugin-scanner come from a separate variable (NICE_PLUGIN /
# GST_SCANNER) in stage-gstreamer-macos.sh rather than the plugins=(...) array, but they are
# just as much a required part of what it stages.
[[ -f "$PLUGIN_DEST/libgstnice.dylib" ]] || { echo "ERROR: libgstnice.dylib missing from staged bundle" >&2; MISSING=1; }
[[ -x "$APP_BUNDLE/Contents/Helpers/gst-plugin-scanner" ]] || { echo "ERROR: gst-plugin-scanner missing from staged bundle" >&2; MISSING=1; }
[[ "$MISSING" -eq 0 ]] || fail "the staged bundle is missing one or more manifest plugins"
echo "    OK -- ${#MANIFEST_PLUGINS[@]} manifest plugins + libgstnice.dylib + gst-plugin-scanner all present"

# ── 3. otool -L on the main binary: no /opt/homebrew or absolute worktree paths ────────────
echo "--> otool -L on the main binary shows no /opt/homebrew or absolute worktree paths"
MAIN_BINARY="$APP_BUNDLE/Contents/MacOS/Photon"
[[ -f "$MAIN_BINARY" ]] || fail "$MAIN_BINARY does not exist"

BAD=0
while IFS= read -r dep; do
    case "$dep" in
        /System/*|/usr/lib/*|@*|"") continue ;;
        /opt/homebrew/*)
            echo "ERROR: $MAIN_BINARY loads a Homebrew path: $dep" >&2
            BAD=1 ;;
        "$REPO_ROOT"/*|/*)
            echo "ERROR: $MAIN_BINARY loads an absolute non-system path: $dep" >&2
            BAD=1 ;;
    esac
done < <(otool -L "$MAIN_BINARY" | tail -n +2 | awk '{print $1}')
[[ "$BAD" -eq 0 ]] || fail "the main binary retains an absolute load path outside @rpath/system"
echo "    OK -- every load command is @rpath/@executable_path or a system library"

# ── 4. Every staged binary under Frameworks/PlugIns/Helpers/MacOS: no keg paths, rpath present ──
#
# #205: check #3 above only ever looked at the main binary. stage-gstreamer-macos.sh's own
# relink pass covers every staged dylib (and asserts the same two properties on itself, in
# place, right after relinking each one) -- this is the independent re-check the issue asked
# for, run separately against whatever the bundle actually contains right now, so a regression
# in the staging script's own self-check does not go unnoticed just because the script that
# would have caught it is the one that regressed.
echo "--> every staged binary has no keg paths and its expected rpath"
STAGED_BINARIES=()
while IFS= read -r binary; do
    STAGED_BINARIES+=("$binary")
done < <(
    {
        [[ -f "$MAIN_BINARY" ]] && printf '%s\n' "$MAIN_BINARY"
        find "$APP_BUNDLE/Contents/Frameworks" "$APP_BUNDLE/Contents/PlugIns/gstreamer" \
            -type f -name '*.dylib' 2>/dev/null
        [[ -x "$APP_BUNDLE/Contents/Helpers/gst-plugin-scanner" ]] \
            && printf '%s\n' "$APP_BUNDLE/Contents/Helpers/gst-plugin-scanner"
    } | sort
)
[[ ${#STAGED_BINARIES[@]} -gt 0 ]] || fail "no staged binaries found under $APP_BUNDLE"

BAD=0
for binary in "${STAGED_BINARIES[@]}"; do
    while IFS= read -r dep; do
        case "$dep" in
            /System/*|/usr/lib/*|@*|"") continue ;;
            /opt/homebrew/*|/usr/local/*)
                echo "ERROR: $binary loads a Homebrew path: $dep" >&2
                BAD=1 ;;
            "$REPO_ROOT"/*|/*)
                echo "ERROR: $binary loads an absolute non-system path: $dep" >&2
                BAD=1 ;;
        esac
    done < <(otool -L "$binary" | tail -n +2 | awk '{print $1}')

    expected_rpath="$(expected_rpath_for_bundle_path "$APP_BUNDLE" "$binary")"
    if ! otool -l "$binary" | awk '/cmd LC_RPATH/{getline; getline; print $2}' \
        | grep -Fx -- "$expected_rpath" >/dev/null; then
        echo "ERROR: $binary is missing its expected rpath ($expected_rpath)" >&2
        BAD=1
    fi
done
[[ "$BAD" -eq 0 ]] || fail "one or more staged binaries retain a keg path or are missing their expected rpath"
echo "    OK -- ${#STAGED_BINARIES[@]} staged binaries checked"

echo ""
echo "test-package-macos-layout: all checks passed for $APP_BUNDLE"
