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

# NOTICE and AUTHORS files: found, for what a licence text only points to.
mkdir -p "$TMP_DIR/notice"
touch "$TMP_DIR/notice/AUTHORS.md" "$TMP_DIR/notice/NOTICE"
assert_eq "NOTICE and AUTHORS" "$TMP_DIR/notice/AUTHORS.md"$'\n'"$TMP_DIR/notice/NOTICE" "$(licence_texts "$TMP_DIR/notice")"

# Manual pages (OpenSSL) and a dictionary (GStreamer) that only have a similar name: not found.
mkdir -p "$TMP_DIR/similar/share/man/man3"
touch "$TMP_DIR/similar/share/man/man3/NOTICEREF_new.3ssl.gz" "$TMP_DIR/similar/license-translations.dict"
assert_eq "similar names" "" "$(licence_texts "$TMP_DIR/similar")"

# Which plugins the SBOM calls Photon-patched. Three small libraries stand in for the plugins and a
# function for Homebrew; staging's change of the load commands is the real one.
BOTTLE="$TMP_DIR/bottle/lib/gstreamer-1.0" STAGED="$TMP_DIR/staged"
mkdir -p "$BOTTLE" "$STAGED"
unset PHOTON_PATCHED_APPLEMEDIA
brew() { echo "$TMP_DIR/bottle"; }
library() { # <answer> <file>
    echo "int answer(void) { return $1; }" | cc -x c -dynamiclib -Wl,-headerpad_max_install_names \
        -install_name "/bottle/$(basename "$2")" -o "$2" -
}
stage() { # <built library> <name of the plugin>
    cp "$1" "$STAGED/$2"
    install_name_tool -id "@rpath/$2" -add_rpath @loader_path/../Frameworks "$STAGED/$2" 2>/dev/null
}
refused() { # <label> <plugin> <words of the refusal>
    local said
    if said="$(plugin_origin "$2" "$STAGED/$2" 2>&1)"; then
        echo "ERROR: $1: accepted as $said" >&2
        exit 1
    fi
    [[ "$said" == *"$3"* ]] || { echo "ERROR: $1: refused with: $said" >&2; exit 1; }
}
library 1 "$BOTTLE/libgstapplemedia.dylib"
library 1 "$BOTTLE/libgstnice.dylib"
library 2 "$TMP_DIR/other.dylib"

for plugin in libgstapplemedia.dylib libgstnice.dylib; do
    stage "$BOTTLE/$plugin" "$plugin"
    if cmp -s "$BOTTLE/$plugin" "$STAGED/$plugin"; then
        echo "ERROR: staging did not change $plugin, so this proves nothing" >&2
        exit 1
    fi
    # The flag alone makes no plugin a patched one.
    for flag in 0 1; do
        assert_eq "the bottle's $plugin, flag $flag" Homebrew \
            "$(PHOTON_PATCHED_APPLEMEDIA=$flag plugin_origin "$plugin" "$STAGED/$plugin")"
    done
done

stage "$TMP_DIR/other.dylib" libgstapplemedia.dylib
assert_eq "another applemedia" "$PATCHED_ORIGIN" \
    "$(plugin_origin libgstapplemedia.dylib "$STAGED/libgstapplemedia.dylib" 2>/dev/null)"
stage "$TMP_DIR/other.dylib" libgstnice.dylib
refused "another libgstnice" libgstnice.dylib "Photon has no patch for it"
echo "not a library" > "$STAGED/libgstnice.dylib"
refused "a file that is no library" libgstnice.dylib "the provenance of libgstnice.dylib is not established"
head -c 2000 "$TMP_DIR/other.dylib" > "$STAGED/libgstapplemedia.dylib"
refused "a library cut off" libgstapplemedia.dylib "the provenance of libgstapplemedia.dylib is not established"

# The two libraries that Photon builds itself. Its own folder of builds stands in for the repository's.
SCRIPT_DIR="$TMP_DIR/repository/scripts/release"
OWN="$TMP_DIR/repository/third_party/build/libintl" HOMEBREWS="$TMP_DIR/bottle/lib/libintl.8.dylib"
mkdir -p "$SCRIPT_DIR" "$OWN"
cp "$REPO_ROOT/scripts/release/mach_o_same_code.py" "$SCRIPT_DIR/"
library 3 "$OWN/libintl.8.dylib"
library 4 "$HOMEBREWS"
intl_origin() { PHOTON_RELEASE_STAGING="$1" own_library_origin libintl gettext "$STAGED/libintl.8.dylib"; }
stage "$OWN/libintl.8.dylib" libintl.8.dylib
for release in 0 1; do
    assert_eq "Photon's libintl, release $release" "Photon's build (scripts/build/build-libintl-macos.sh) of" \
        "$(intl_origin "$release")"
done
stage "$HOMEBREWS" libintl.8.dylib
assert_eq "Homebrew's libintl in a dev build" Homebrew "$(intl_origin 0)"
if said="$(intl_origin 1 2>&1)"; then echo "ERROR: Homebrew's libintl in a release: accepted as $said" >&2; exit 1; fi
stage "$TMP_DIR/other.dylib" libintl.8.dylib
for release in 0 1; do
    if said="$(intl_origin "$release" 2>&1)"; then echo "ERROR: another libintl: accepted as $said" >&2; exit 1; fi
    [[ "$said" == *"libintl.8.dylib is not the one that scripts/build/build-libintl-macos.sh made"* ]] \
        || { echo "ERROR: another libintl: refused with: $said" >&2; exit 1; }
done
SCRIPT_DIR="$REPO_ROOT/scripts/release"

rm "$BOTTLE"/*
refused "no bottle" libgstapplemedia.dylib "no bottle at"
PHOTON_PATCHED_APPLEMEDIA=1
assert_eq "no bottle, patched staging" "$PATCHED_ORIGIN" \
    "$(plugin_origin libgstapplemedia.dylib "$STAGED/libgstapplemedia.dylib" 2>/dev/null)"
refused "no bottle, patched staging, another plugin" libgstnice.dylib "no bottle at"

echo "==> GStreamer SBOM licence finder and library origin checks PASSED"
