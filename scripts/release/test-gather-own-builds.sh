#!/usr/bin/env bash
# Self-test of scripts/release/gather-own-builds.sh: lays each folder out from this repository, and looks there
# for everything that the real build script names. The run itself is with a stand-in for each build script and a
# made-up source, so nothing is downloaded or compiled; the release workflows run the real ones.
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
tmp="$(mktemp -d "${TMPDIR:-/tmp}/photon-test-own-builds.XXXXXX")"
trap 'rm -rf "$tmp"' EXIT
fail() { echo "ERROR: $*" >&2; [[ ! -s "$tmp/out" ]] || sed 's/^/    | /' "$tmp/out" >&2; exit 1; }

root="$tmp/photon" src="$tmp/src" lock="docs/licenses/gstreamer-macos-release-lock.json"
mkdir -p "$root/docs/licenses" "$root/third_party/build/cache" "$tmp/bin"
cp -R "$REPO_ROOT/scripts" "$root/"
cp -R "$REPO_ROOT/third_party/patches" "$root/third_party/"
# The real recipes, with a made-up source each.
recipes="$(jq -r '["patched_plugins", "rebuilt_libraries"][] as $k | (.[$k] // {}) | to_entries[] | select(.key != "_comment") | [$k, .key] | @tsv' "$REPO_ROOT/$lock")"
cp "$REPO_ROOT/$lock" "$root/$lock"
while IFS=$'\t' read -r kind name; do
    echo "source of $name" >"$tmp/$name-1.0.tar.xz"
    jq --arg k "$kind" --arg n "$name" --arg sha "$(shasum -a 256 "$tmp/$name-1.0.tar.xz" | cut -d' ' -f1)" \
        '.[$k][$n].source |= (.url = "https://example.invalid/\($n)-1.0.tar.xz" | .sha256 = $sha)' "$root/$lock" >"$tmp/lock"
    mv "$tmp/lock" "$root/$lock"
done <<<"$recipes"
cat >"$tmp/bin/curl" <<'CURL'
#!/usr/bin/env bash
while [[ $# -gt 0 ]]; do case "$1" in https://*) url="$1" ;; -o) out="$2"; shift ;; esac; shift; done
cp "$T/$(basename "$url")" "$out"
CURL
chmod +x "$tmp/bin/curl"
export T="$tmp" PATH="$tmp/bin:$PATH" PHOTON_NO_LOG=1
gather() { bash "$root/scripts/release/gather-own-builds.sh" "$@" >"$tmp/out" 2>&1; }
refuses() { if gather --check "$src"; then fail "$1 was accepted"; fi; grep -qF -- "$2" "$tmp/out" || fail "$1: the output does not say '$2'"; }

gather "$src" || fail "could not lay the folders out"
while IFS=$'\t' read -r kind name; do
    folder="$src/photon-$name"
    [[ -d "$folder" ]] || fail "the lock has a recipe for $name, and there is no photon-$name"
    built_by="$(jq -r --arg k "$kind" --arg n "$name" '.[$k][$n].built_by' "$root/$lock")"
    [[ -x "$folder/$built_by" ]] || fail "photon-$name has no $built_by"
    # What the real script and the files that it reads name below the repository, but for the build folder.
    # shellcheck disable=SC2016 # the variable's name is what is looked for
    named="$(grep -rhoE '\$REPO_ROOT/(scripts|third_party/patches)/[A-Za-z0-9_./-]+' "$folder/scripts" | sed 's/^\$REPO_ROOT.//' | sort -u)"
    [[ -n "$named" ]] || fail "$built_by names no file of the repository; has its form changed?"
    while IFS= read -r path; do [[ -e "$folder/$path" ]] || fail "$built_by reads $path, which photon-$name lacks"; done <<<"$named"
    # From here on a stand-in: the "library" is the source.
    library="$(jq -r --arg k "$kind" --arg n "$name" '.[$k][$n].library // "libgst\($n).dylib"' "$root/$lock")"
    for script in "$folder/$built_by" "$root/$built_by"; do
        cat >"$script" <<BUILD
#!/usr/bin/env bash
set -euo pipefail
R="\$(cd "\$(dirname "\${BASH_SOURCE[0]}")/../.." && pwd)"
source "\$R/scripts/lib/log.sh"
mkdir -p "\$R/third_party/build/$name"
[[ -f "\$R/third_party/build/cache/$name-1.0.tar.xz" ]] || curl "https://example.invalid/$name-1.0.tar.xz" -o "\$R/third_party/build/cache/$name-1.0.tar.xz"
cp "\$R/third_party/build/cache/$name-1.0.tar.xz" "\$R/third_party/build/$name/$library"
BUILD
    done
    bash "$root/$built_by"
done <<<"$recipes"

gather --check "$src" || fail "the complete folders were refused"
[[ "$(grep -c 'its script runs from there and makes the same' "$tmp/out")" == "$(wc -l <<<"$recipes" | tr -d ' ')" ]] || fail "not every library was compared"
while IFS=$'\t' read -r kind name; do
    source="third_party/build/cache/$name-1.0.tar.xz"
    mv "$src/photon-$name/$source" "$tmp/kept"
    refuses "photon-$name without its source" "photon-$name has no $source"
    echo damaged >"$src/photon-$name/$source"
    refuses "photon-$name with a damaged source" "photon-$name: $source has not the SHA-256 of the lock"
    mv "$tmp/kept" "$src/photon-$name/$source"
    # A library that is built from its unchanged source has no patches, and its list in the lock is empty.
    patches="$(jq --arg k "$kind" --arg n "$name" '.[$k][$n].patches | length' "$root/$lock")"
    if [[ "$patches" == 0 ]]; then
        [[ ! -e "$src/photon-$name/third_party/patches" ]] || fail "photon-$name has patches that the lock does not name"
        # shellcheck disable=SC2016 # jq's variables
        changes=('del(.[$k][$n])' 'del(.[$k][$n].patches)' '.[$k][$n].patches = null' '.[$k][$n].patches = {}' 'del(.[$k][$n].source)')
    else
        patch="$(cd "$src/photon-$name" && find third_party/patches -name '*.patch' | sort | head -1)"
        cp "$src/photon-$name/$patch" "$tmp/kept"
        echo >>"$src/photon-$name/$patch"
        refuses "photon-$name with a changed patch" "photon-$name: $patch has not the SHA-256 of the lock"
        mv "$tmp/kept" "$src/photon-$name/$patch"
        # shellcheck disable=SC2016 # jq's variables
        changes=('del(.[$k][$n])' '.[$k][$n].patches = []' 'del(.[$k][$n].patches[0].sha256)' 'del(.[$k][$n].source)')
    fi
    mv "$src/photon-$name/scripts/lib/log.sh" "$tmp/kept"
    refuses "photon-$name without log.sh" "does not run from photon-$name"
    mv "$tmp/kept" "$src/photon-$name/scripts/lib/log.sh"
    library="$(find "$root/third_party/build/$name" -name '*.dylib')"
    mv "$library" "$tmp/kept"
    refuses "photon-$name without a build to compare with" "no third_party/build/$name/$(basename "$library") to compare with"
    cp "$tmp/kept" "$library"; echo other >"$library"
    refuses "another library than photon-$name makes" "photon-$name does not make the $(basename "$library")"
    mv "$tmp/kept" "$library"
    # A lock without the recipe, or with a part of it: nothing to compare with is not a match.
    cp "$root/$lock" "$tmp/kept"
    for change in "${changes[@]}"; do
        jq --arg k "$kind" --arg n "$name" "$change" "$tmp/kept" >"$root/$lock"
        refuses "photon-$name with the lock changed by $change" "the lock has no complete recipe .$kind.$name"
        if gather "$tmp/none"; then fail "photon-$name was laid out with the lock changed by $change"; fi
    done
    echo "{" >"$root/$lock"
    refuses "photon-$name with a lock that is not JSON" "the lock has no complete recipe"
    mv "$tmp/kept" "$root/$lock"
done <<<"$recipes"
gather --check "$src" || fail "the folders were refused after they were put right"
echo "==> own build folder checks PASSED"
