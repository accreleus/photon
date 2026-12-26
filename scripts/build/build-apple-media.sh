#!/usr/bin/env bash
# scripts/build/build-apple-media.sh — the libraries that the iOS or tvOS app links for its media engine.
#
#   scripts/build/build-apple-media.sh ios-arm64|ios-arm64-simulator|tvos-arm64|tvos-arm64-simulator
#
# The app has one OpenSSL, the version in docs/licenses/openssl-lock.json. GStreamer's framework is one static archive
# with everything in it, an OpenSSL too. This makes a copy of the slice's archive without that one, for arm64 only, and puts
# the one that scripts/build/build-openssl.sh builds beside it:
#
#   build/tvos-deps/media/<target>/libGStreamer.a, libssl.a, libcrypto.a and build.json
#
# To link the lock's first and leave the archive as it is would not do. The lock's is built without the parts that
# nothing here uses. If something needed one of them, the linker would take it from the archive, and the app would have
# parts of two OpenSSLs. The check of the finished app does not find each such app, so this script is what rules it out: the
# linker is offered one OpenSSL. Out of the copy, a missing function is an error of the link.
#
# After fetch-tvos-gstreamer.sh; shells/photon/apple-mobile/build.sh calls it. Nothing is done when the folder is already made
# from this framework, this lock and these scripts, and its libraries are as they were made. The copy takes 0.7 GB for tvOS
# and 1.3 GB for iOS. The first run for a target takes about a minute.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
fail() { echo "build-apple-media.sh: $*" >&2; exit 1; }
[[ $# == 1 ]] || { echo "usage: build-apple-media.sh <target>" >&2; exit 2; }
target="$1"
# objects: how many of the archive's objects are OpenSSL's, in the framework that fetch-tvos-gstreamer.sh fetches.
case "$target" in
    ios-arm64) slice="$target" objects=1086 ;;
    ios-arm64-simulator) slice=ios-arm64_x86_64-simulator objects=1086 ;;
    tvos-arm64) slice="$target" objects=1086 ;;
    tvos-arm64-simulator) slice=tvos-arm64_x86_64-simulator objects=1086 ;;
    *) echo "build-apple-media.sh: no target $target" >&2; exit 2 ;;
esac
framework="${GSTREAMER_XCFRAMEWORK:-$ROOT/build/tvos-deps/GStreamer.xcframework}"
archive="$framework/$slice/libGStreamer.a"
for file in "$archive" "$framework/Info.plist"; do
    [[ -f "$file" ]] || fail "$file is missing; run scripts/build/fetch-tvos-gstreamer.sh"
done
command -v jq >/dev/null || fail "jq is not installed"
media="$ROOT/build/tvos-deps/media"
dest="$media/$target"

sum() { shasum -a 256 "$1" | cut -d' ' -f1; }
scripts=("${BASH_SOURCE[0]}" "$ROOT"/scripts/build/{build-openssl.sh,check-apple-media.py} "$ROOT"/scripts/lib/{macho,openssl_lock}.py)
recipe="$(jq -n --arg target "$target" --arg archive "$(stat -f '%z bytes of %m' "$archive")" \
    --arg framework "$(sum "$framework/Info.plist")" --arg lock "$(sum "$ROOT/docs/licenses/openssl-lock.json")" \
    --arg scripts "$(cat "${scripts[@]}" | shasum -a 256 | cut -d' ' -f1)" \
    --arg system "$(grep -A 2 'deploymentTarget:' "$ROOT/shells/photon/apple-mobile/xcode/project.yml" | tr -s ' \n' ' ')" \
    --arg xcode "$(xcodebuild -version | paste -sd' ' -)" \
    '{target: $target, archive: $archive, framework: $framework, lock: $lock, scripts: $scripts, system: $system,
      xcode: $xcode}')"
sums() { # of the three libraries in a folder
    jq -n --arg gst "$(sum "$1/libGStreamer.a")" --arg ssl "$(sum "$1/libssl.a")" --arg crypto "$(sum "$1/libcrypto.a")" \
        '{"libGStreamer.a": $gst, "libssl.a": $ssl, "libcrypto.a": $crypto}'
}
made() { # whether the folder is there, from this recipe and unchanged
    [[ -f "$dest/build.json" && -f "$dest/libGStreamer.a" && -f "$dest/libssl.a" && -f "$dest/libcrypto.a" ]] || return 1
    [[ "$(jq -S .recipe "$dest/build.json")" == "$(jq -S . <<<"$recipe")" ]] || return 1
    [[ "$(jq -S .archives "$dest/build.json")" == "$(sums "$dest" | jq -S .)" ]]
}
if made; then exit 0; fi

# Everything is made in a folder of its own, which takes the place of the old one when it is whole. Two builds at once do
# not touch each other's.
mkdir -p "$media"
find "$media" -maxdepth 1 -name ".$target.*" -mmin +360 -exec rm -rf {} + # left by a build that was killed
work="$(mktemp -d "$media/.$target.XXXXXX")"
trap 'rm -rf "$work" "$work".old.*' EXIT
new="$work/new"
mkdir "$new"
bash "$ROOT/scripts/build/build-openssl.sh" "$target" "$work/openssl"
mv "$work/openssl/lib/libssl.a" "$work/openssl/lib/libcrypto.a" "$new/"

copy="$new/libGStreamer.a"
if [[ "$(lipo -archs "$archive")" == arm64 ]]; then cp "$archive" "$copy"; else lipo "$archive" -thin arm64 -output "$copy"; fi
chmod u+w "$copy"
# Before ar changes the copy: it leaves out, without a word, a member that is no object of the kind it knows.
python3 -I -B "$ROOT/scripts/build/check-apple-media.py" "$copy" || fail "$archive is not what this script can work on"
# The framework's archive names each object after the library that it is from.
ar -t "$copy" >"$work/objects"
members="$(grep -vc '^__.SYMDEF' "$work/objects" || true)"
taken="$(grep -cE '^lib(ssl|crypto)_a-' "$work/objects" || true)"
[[ "$taken" == "$objects" ]] \
    || fail "$archive has $taken objects of OpenSSL's, not $objects: look at this framework again, and how it names them"
export ZERO_AR_DATE=1 # no time of the build in the archive
grep -E '^lib(ssl|crypto)_a-' "$work/objects" | xargs ar -d "$copy"
ranlib -no_warning_for_no_symbols "$copy"

# Nothing but OpenSSL's objects is gone, every member can still be read, and the lock's OpenSSL is one build.
python3 -I -B "$ROOT/scripts/build/check-apple-media.py" "$new" "$((members - taken))" || fail "these libraries cannot be linked"
# Names prove little: whatever is left must not define one function or table that the lock's OpenSSL defines.
# (Without --no-llvm-bc, nm stops at objects with bitcode from a newer compiler and leaves their names out.)
names() { nm --no-llvm-bc -gUj "$@" 2>"$work/nm.log" | grep '^_' | sort -u; }
names "$new/libssl.a" "$new/libcrypto.a" >"$work/names" || fail "cannot read the names in OpenSSL: $(head -3 "$work/nm.log")"
names "$copy" >"$work/names-left" || fail "cannot read the names in $copy: $(head -3 "$work/nm.log")"
twice="$(comm -12 "$work/names" "$work/names-left")"
[[ -z "$twice" ]] || fail "$copy still defines names of OpenSSL's: $(paste -sd' ' - <<<"$twice" | cut -c1-300)"

jq -n --argjson recipe "$recipe" --slurpfile openssl "$work/openssl/build.json" --argjson taken "$taken" \
    --argjson archives "$(sums "$new")" \
    '{recipe: $recipe, openssl: $openssl[0], objects_left_out: $taken, archives: $archives}' >"$new/build.json"
# mv would put the new folder into one that another build has just put there; rename(2) refuses that.
for try in 1 2 3 4 5; do
    if made; then break; fi # by another build, meanwhile
    perl -e 'rename $ARGV[0], $ARGV[1]' "$dest" "$work.old.$try"
    if perl -e 'exit !rename $ARGV[0], $ARGV[1]' "$new" "$dest"; then break; fi
done
made || fail "$dest is not what was made; is another build at work there?"
echo "==> $dest: GStreamer without its own OpenSSL ($taken objects left out), and the lock's"
