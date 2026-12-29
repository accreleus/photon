#!/usr/bin/env bash
# Sourced, not executed: downloads that a lock pins.

# sha256_is <file> <SHA-256>
sha256_is() { printf '%s  %s\n' "$2" "$1" | shasum -a 256 -c - >/dev/null 2>&1; }

# locked_download <url> <SHA-256> <folder>
# The path of the archive on stdout, and 1 when it is not the pinned one. An archive of the same name in
# PHOTON_DOWNLOAD_CACHE is taken instead of a download, and checked in the same way.
locked_download() {
    local url="$1" sha="$2" folder="$3" name="${1##*/}" file
    if [[ -n "${PHOTON_DOWNLOAD_CACHE:-}" && -f "$PHOTON_DOWNLOAD_CACHE/$name" ]]; then
        file="$PHOTON_DOWNLOAD_CACHE/$name"
    else
        file="$folder/$name"
        if [[ ! -f "$file" ]]; then
            echo "==> $url" >&2
            mkdir -p "$folder"
            curl -fL --retry 2 -C - "$url" -o "$file.part" >&2 || {
                echo "ERROR: no download; if it cannot go on with $file.part, delete that file" >&2
                return 1
            }
            mv "$file.part" "$file"
        fi
    fi
    if ! sha256_is "$file" "$sha"; then
        echo "ERROR: $file is not the locked archive (SHA-256 $sha); delete it to load it again" >&2
        return 1
    fi
    echo "$file"
}
