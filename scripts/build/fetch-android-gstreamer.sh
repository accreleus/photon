#!/usr/bin/env bash
# scripts/build/fetch-android-gstreamer.sh — GStreamer for libgstreamer_android.so, into
# build/android-deps/gstreamer.
#
#   scripts/build/fetch-android-gstreamer.sh
#
# Downloads GStreamer's official Android archive (1.0 GB), as
# docs/licenses/gstreamer-android-lock.json names it, and refuses one with another SHA-256. Of it only the
# arm64 headers and the libraries of docs/licenses/gstreamer-android-libraries.tsv are unpacked, each
# compared with its own SHA-256 there. Nothing is installed on the machine.
#
# PHOTON_DOWNLOAD_CACHE names a folder that may already have the archive, to save the download.
# PHOTON_ANDROID_DEPS names another folder than build/android-deps; the `gstreamer` in it is replaced.
#
# Next: build-openssl.sh, then link-gstreamer-android.py.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
LOCK="$ROOT/docs/licenses/gstreamer-android-lock.json"
TABLE="$ROOT/docs/licenses/gstreamer-android-libraries.tsv"
DEST="${PHOTON_ANDROID_DEPS:-$ROOT/build/android-deps}"
# shellcheck source=scripts/lib/locked-download.sh
source "$ROOT/scripts/lib/locked-download.sh"
command -v jq >/dev/null || { echo "fetch-android-gstreamer.sh: jq is not installed" >&2; exit 1; }

archive="$(locked_download "$(jq -er .gstreamer.url "$LOCK")" "$(jq -er .gstreamer.sha256 "$LOCK")" "$DEST")"

# Unpacked beside the old one and moved into its place, so a run that stops half-way leaves no mixture.
new="$DEST/.new"
rm -rf "$new"
mkdir -p "$new/gstreamer"
members=(arm64/include arm64/lib/glib-2.0/include)
while IFS=$'\t' read -r kind _ _ file _; do
    [[ "$kind" == \#* || "$file" != gstreamer/* ]] || members+=("arm64/${file#gstreamer/}")
done <"$TABLE"
echo "==> unpacking"
tar -xf "$archive" -C "$new/gstreamer" --strip-components 1 "${members[@]}"

while IFS=$'\t' read -r kind name _ file sha _; do
    [[ "$kind" == \#* || "$file" != gstreamer/* ]] && continue
    if ! sha256_is "$new/$file" "$sha"; then
        echo "fetch-android-gstreamer.sh: $name ($file) is not the listed file (SHA-256 $sha)" >&2
        exit 1
    fi
done <"$TABLE"

rm -rf "${DEST:?}/gstreamer"
mv "$new/gstreamer" "$DEST/gstreamer"
rmdir "$new"
echo "==> $DEST/gstreamer: GStreamer $(jq -r .gstreamer.version "$LOCK")"
