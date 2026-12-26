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
# --check compares the source and the patches in each folder with the lock, copies the folder, runs its script
# in the copy, and compares code and data of the library with the one in third_party/build of this repository,
# which the app was built with. The patched applemedia plugin is optional: without one there, its script only
# has to run. It needs what the build scripts need. The release workflows do both.
#
# Both fail when the lock has no complete recipe for a library: source, SHA-256 and the list of patches. The
# list may be empty only for a library that is built from its unchanged source (`rebuilt_libraries`).
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
LOCK="$REPO_ROOT/docs/licenses/gstreamer-macos-release-lock.json"

# name, recipe in the lock, build script, library, and what else the script reads
own_builds() {
    printf '%s\t%s\t%s\t%s\t%s\n' \
        libnice .rebuilt_libraries.libnice scripts/build/build-libnice-macos.sh libnice.10.dylib \
        "scripts/lib/log.sh scripts/lib/own-library.sh scripts/build/compiled_files.py" \
        libintl .rebuilt_libraries.libintl scripts/build/build-libintl-macos.sh libintl.8.dylib \
        "scripts/lib/log.sh scripts/lib/own-library.sh scripts/build/compiled_files.py" \
        applemedia .patched_plugins.applemedia scripts/build/build-gstreamer-patched-macos.sh libgstapplemedia.dylib \
        "scripts/lib/log.sh scripts/lib/applemedia-patches.sh"
}

# What the lock pins for a recipe: file and SHA-256, the source first. Not read through `< <(jq ...)`, which would
# hide that jq failed and leave nothing to compare.
pinned() {
    local unpatched=false
    [[ "$1" == .rebuilt_libraries.* ]] && unpatched=true
    jq -er --argjson unpatched "$unpatched" "$1"' | (.source | ["third_party/build/cache/" + (.url | split("/") | last), .sha256]),
        (.patches | if type == "array" and (length > 0 or $unpatched) then .[] else error("no patches") end | [.path, .sha256])
        | if all(type == "string" and length > 0) then @tsv else error("a field is missing") end' "$LOCK" \
        || { echo "ERROR: the lock has no complete recipe $1" >&2; return 1; }
}

lay_out() {
    local folder="$1" recipe="$2" script="$3" others="$4" url file source pins
    pins="$(pinned "$recipe")" || exit 1
    mkdir -p "$folder/third_party/build/cache"
    # shellcheck disable=SC2086 # `others` is a list
    while IFS= read -r file; do
        mkdir -p "$folder/$(dirname "$file")"
        cp "$REPO_ROOT/$file" "$folder/$file"
    done < <(printf '%s\n' "$script" $others; sed '1d; s/'$'\t''.*//' <<<"$pins")
    url="$(jq -r "$recipe.source.url" "$LOCK")"
    source="$folder/third_party/build/cache/$(basename "$url")"
    # The build has downloaded it.
    if [[ -f "$REPO_ROOT/third_party/build/cache/$(basename "$url")" ]]; then
        cp "$REPO_ROOT/third_party/build/cache/$(basename "$url")" "$source"
    else
        curl -fsSL --retry 3 "$url" -o "$source"
    fi
    locked "$folder" "$recipe"
}

# The source and the patches in a folder are the lock's. The build script would download a source that is missing
# or damaged there, and so hide that.
locked() {
    local folder="$1" recipe="$2" file sha pins
    pins="$(pinned "$recipe")" || exit 1
    while IFS=$'\t' read -r file sha; do
        [[ -f "$folder/$file" ]] || { echo "ERROR: $(basename "$folder") has no $file" >&2; exit 1; }
        [[ "$(shasum -a 256 "$folder/$file" | cut -d' ' -f1)" == "$sha" ]] \
            || { echo "ERROR: $(basename "$folder"): $file has not the SHA-256 of the lock" >&2; exit 1; }
    done <<<"$pins"
}

rebuild() {
    local folder="$1" name="$2" recipe="$3" script="$4" library="$5" copy built
    built="third_party/build/$name/$library"
    if [[ ! -f "$REPO_ROOT/$built" && "$recipe" != .patched_plugins.* ]]; then
        echo "ERROR: no $built to compare with" >&2
        exit 1
    fi
    locked "$folder" "$recipe"
    copy="$(mktemp -d "${TMPDIR:-/tmp}/photon-own-build.XXXXXX")"
    cp -R "$folder/." "$copy/"
    if ! bash "$copy/$script" >"$copy/output" 2>&1; then
        tail -20 "$copy/output" >&2
        echo "ERROR: $script does not run from $(basename "$folder")" >&2
        exit 1
    fi
    if [[ ! -f "$REPO_ROOT/$built" ]]; then
        echo "==> $(basename "$folder"): its script runs from there and makes $library (this build has none to compare)"
    elif python3 -B "$REPO_ROOT/scripts/release/runtime_notices.py" same-code "$copy/$built" "$REPO_ROOT/$built"; then
        echo "==> $(basename "$folder"): its script runs from there and makes the same $library"
    else
        echo "ERROR: $(basename "$folder") does not make the $library that the app was built with" >&2
        exit 1
    fi
    rm -rf "$copy"
}

check=0
if [[ "${1:-}" == --check ]]; then check=1; shift; fi
[[ $# -eq 1 ]] || { echo "usage: $0 [--check] <folder>" >&2; exit 2; }
while IFS=$'\t' read -r name recipe script library others <&3; do
    if [[ "$check" == 1 ]]; then
        rebuild "$1/photon-$name" "$name" "$recipe" "$script" "$library"
    else
        lay_out "$1/photon-$name" "$recipe" "$script" "$others"
        echo "==> photon-$name: $(cd "$1/photon-$name" && find . -type f | wc -l | tr -d ' ') files"
    fi
done 3< <(own_builds)
