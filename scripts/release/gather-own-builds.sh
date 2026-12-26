#!/usr/bin/env bash
# Lay out what rebuilds the libraries of the macOS app that Photon builds itself.
#
#   scripts/release/gather-own-builds.sh <folder>          photon-<name>/ in <folder>, for the source archive
#   scripts/release/gather-own-builds.sh --check <folder>  run each build script from there, and compare
#
# Each photon-<name>/ has the build script and all it reads in the same folders as this repository, so the
# script runs from there; and the source where the script looks for it before it downloads anything. URLs and
# SHA-256 come from the release lock.
#
# --check copies each folder, runs its script in the copy, and compares code and data of the library with the
# one in third_party/build of this repository, which the app was built with. It needs what the build scripts
# need. The release workflows do both.
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
LOCK="$REPO_ROOT/docs/licenses/gstreamer-macos-release-lock.json"

# name, recipe in the lock, build script, library, and what else the script reads
own_builds() {
    printf '%s\t%s\t%s\t%s\t%s\n' \
        libidn2 .rebuilt_libraries.libidn2 scripts/build/build-libidn2-macos.sh libidn2.0.dylib \
        "scripts/lib/log.sh"
}

lay_out() {
    local folder="$1" recipe="$2" script="$3" others="$4" url sha file source
    mkdir -p "$folder/third_party/build/cache"
    # shellcheck disable=SC2086 # `others` is a list
    while IFS= read -r file; do
        mkdir -p "$folder/$(dirname "$file")"
        cp "$REPO_ROOT/$file" "$folder/$file"
    done < <(printf '%s\n' "$script" $others; jq -r "$recipe.patches[].path" "$LOCK")
    url="$(jq -r "$recipe.source.url" "$LOCK")"
    sha="$(jq -r "$recipe.source.sha256" "$LOCK")"
    source="$folder/third_party/build/cache/$(basename "$url")"
    # The build has downloaded it.
    if [[ -f "$REPO_ROOT/third_party/build/cache/$(basename "$url")" ]]; then
        cp "$REPO_ROOT/third_party/build/cache/$(basename "$url")" "$source"
    else
        curl -fsSL --retry 3 "$url" -o "$source"
    fi
    echo "$sha  $source" | shasum -a 256 -c - >/dev/null || { echo "ERROR: $source is not the locked source" >&2; exit 1; }
}

rebuild() {
    local folder="$1" name="$2" script="$3" library="$4" copy built
    built="third_party/build/$name/$library"
    [[ -f "$REPO_ROOT/$built" ]] || { echo "ERROR: no $built to compare with" >&2; exit 1; }
    copy="$(mktemp -d "${TMPDIR:-/tmp}/photon-own-build.XXXXXX")"
    cp -R "$folder/." "$copy/"
    if ! bash "$copy/$script" >"$copy/output" 2>&1; then
        tail -20 "$copy/output" >&2
        echo "ERROR: $script does not run from $(basename "$folder")" >&2
        exit 1
    fi
    python3 -B "$REPO_ROOT/scripts/release/runtime_notices.py" same-code "$copy/$built" "$REPO_ROOT/$built" \
        || { echo "ERROR: $(basename "$folder") does not make the $library that the app was built with" >&2; exit 1; }
    rm -rf "$copy"
    echo "==> $(basename "$folder"): its script runs from there and makes the same $library"
}

check=0
if [[ "${1:-}" == --check ]]; then check=1; shift; fi
[[ $# -eq 1 ]] || { echo "usage: $0 [--check] <folder>" >&2; exit 2; }
while IFS=$'\t' read -r name recipe script library others <&3; do
    if [[ "$check" == 1 ]]; then
        rebuild "$1/photon-$name" "$name" "$script" "$library"
    else
        lay_out "$1/photon-$name" "$recipe" "$script" "$others"
        echo "==> photon-$name: $(cd "$1/photon-$name" && find . -type f | wc -l | tr -d ' ') files"
    fi
done 3< <(own_builds)
