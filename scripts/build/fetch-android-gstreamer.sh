#!/usr/bin/env bash
# scripts/build/fetch-android-gstreamer.sh — what libgstreamer_android.so is made of, into
# build/android-deps.
#
#   scripts/build/fetch-android-gstreamer.sh
#
# GStreamer's official Android archive (1.0 GB) and OpenSSL's source archive, both as
# docs/licenses/gstreamer-android-lock.json names them; an archive with another SHA-256 is refused. Of
# GStreamer's, only the arm64 headers and the libraries of docs/licenses/gstreamer-android-libraries.tsv
# are unpacked, each compared with its own SHA-256 there. Nothing is installed on the machine.
#
# PHOTON_ANDROID_DEPS_CACHE names a folder that already has the archives, to save the download. They
# are checked in the same way.
#
# Next: build-openssl-android.sh, then link-gstreamer-android.py.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
LOCK="$ROOT/docs/licenses/gstreamer-android-lock.json"
TABLE="$ROOT/docs/licenses/gstreamer-android-libraries.tsv"
DEST="${PHOTON_ANDROID_DEPS:-$ROOT/build/android-deps}"
command -v jq >/dev/null || { echo "fetch-android-gstreamer.sh: jq is not installed" >&2; exit 1; }
mkdir -p "$DEST"

sha256_is() { printf '%s  %s\n' "$2" "$1" | shasum -a 256 -c - >/dev/null 2>&1; }

# fetch <key in the lock>: the path of the checked archive, on stdout
fetch() {
    local url sha name file
    url="$(jq -er ".$1.url" "$LOCK")"
    sha="$(jq -er ".$1.sha256" "$LOCK")"
    name="${url##*/}"
    if [[ -n "${PHOTON_ANDROID_DEPS_CACHE:-}" && -f "$PHOTON_ANDROID_DEPS_CACHE/$name" ]]; then
        file="$PHOTON_ANDROID_DEPS_CACHE/$name"
    else
        file="$DEST/$name"
        if [[ ! -f "$file" ]]; then
            echo "==> $url" >&2
            curl -fL --retry 2 -C - "$url" -o "$file.part" >&2
            mv "$file.part" "$file"
        fi
    fi
    if ! sha256_is "$file" "$sha"; then
        echo "fetch-android-gstreamer.sh: $file is not the locked archive (SHA-256 $sha)" >&2
        exit 1
    fi
    echo "$file"
}

openssl="$(fetch openssl)"
gstreamer="$(fetch gstreamer)"

# Unpacked beside the old one and moved into its place, so a run that stops half-way leaves no mixture.
new="$DEST/.new"
rm -rf "$new"
mkdir -p "$new/gstreamer" "$new/openssl-source"
members=(arm64/include arm64/lib/glib-2.0/include)
while IFS=$'\t' read -r kind _ _ file _; do
    [[ "$kind" == \#* || "$file" != gstreamer/* ]] || members+=("arm64/${file#gstreamer/}")
done <"$TABLE"
echo "==> unpacking" >&2
tar -xf "$gstreamer" -C "$new/gstreamer" --strip-components 1 "${members[@]}"
tar -xf "$openssl" -C "$new/openssl-source" --strip-components 1

while IFS=$'\t' read -r kind name _ file sha _; do
    [[ "$kind" == \#* || "$file" != gstreamer/* ]] && continue
    if ! sha256_is "$new/$file" "$sha"; then
        echo "fetch-android-gstreamer.sh: $name ($file) is not the listed file (SHA-256 $sha)" >&2
        exit 1
    fi
done <"$TABLE"

for part in gstreamer openssl-source; do
    rm -rf "${DEST:?}/$part"
    mv "$new/$part" "$DEST/$part"
done
rmdir "$new"
echo "==> $DEST: GStreamer $(jq -r .gstreamer.version "$LOCK"), OpenSSL $(jq -r .openssl.version "$LOCK") (source)"
