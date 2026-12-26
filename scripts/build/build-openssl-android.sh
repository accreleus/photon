#!/usr/bin/env bash
# scripts/build/build-openssl-android.sh — libssl.a and libcrypto.a for libgstreamer_android.so.
#
#   ANDROID_HOME=<sdk> scripts/build/build-openssl-android.sh
#
# Builds the source that fetch-android-gstreamer.sh unpacked, unmodified, for arm64 with the NDK and the
# API level of scripts/build/photon-build.sh and the options of
# docs/licenses/gstreamer-android-lock.json: static, and without the parts that nothing in the library
# uses. Writes build/android-deps/openssl/lib and openssl/build.json, which the link script reads.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
LOCK="$ROOT/docs/licenses/gstreamer-android-lock.json"
DEST="${PHOTON_ANDROID_DEPS:-$ROOT/build/android-deps}"
SOURCE="$DEST/openssl-source"
setting() { sed -n "s/^$1=//p" "$ROOT/scripts/build/photon-build.sh"; }
ndk="$(setting ANDROID_NDK)"
api="$(setting ANDROID_API)"
export ANDROID_NDK_ROOT="${ANDROID_NDK_HOME:-${ANDROID_HOME:-}/ndk/$ndk}"
[[ -d "$ANDROID_NDK_ROOT" ]] || { echo "build-openssl-android.sh: no NDK $ndk in ANDROID_HOME" >&2; exit 1; }
[[ -f "$SOURCE/VERSION.dat" ]] || { echo "build-openssl-android.sh: run fetch-android-gstreamer.sh first" >&2; exit 1; }

version="$(jq -er .openssl.version "$LOCK")"
have="$(sed -n 's/^MAJOR=//p; s/^MINOR=//p; s/^PATCH=//p' "$SOURCE/VERSION.dat" | paste -sd. -)"
[[ "$have" == "$version" ]] || { echo "build-openssl-android.sh: the source is $have, the lock has $version" >&2; exit 1; }
options=()
while IFS= read -r option; do options+=("$option"); done < <(jq -r '.openssl.options[]' "$LOCK")

host=("$ANDROID_NDK_ROOT"/toolchains/llvm/prebuilt/*/bin)
export PATH="${host[0]}:$PATH"
# The library keeps a build time and its compiler line. A fixed time, and folders that name no machine.
SOURCE_DATE_EPOCH="$(python3 -c 'import calendar, re, sys, time
date = re.search(r"RELEASE_DATE=\"(.*)\"", open(sys.argv[1]).read())[1]
print(calendar.timegm(time.strptime(date, "%d %b %Y")))' "$SOURCE/VERSION.dat")"
export SOURCE_DATE_EPOCH

work="$DEST/openssl-build"
rm -rf "$work"
mkdir -p "$work"
cd "$work"
perl "$SOURCE/Configure" android-arm64 "-D__ANDROID_API__=$api" --release \
    --prefix=/usr/local --openssldir=/usr/local/ssl --libdir=lib "${options[@]}" >configure.log
make -j "${JOBS:-8}" build_libs >make.log 2>&1 || { tail -40 make.log >&2; exit 1; }

rm -rf "$DEST/openssl"
mkdir -p "$DEST/openssl/lib"
cp libssl.a libcrypto.a "$DEST/openssl/lib/"
sum() { shasum -a 256 "$1" | cut -d' ' -f1; }
jq -n --arg version "$version" --arg source "$(jq -r .openssl.sha256 "$LOCK")" --arg ndk "$ndk" --argjson api "$api" \
    --argjson options "$(jq .openssl.options "$LOCK")" --arg ssl "$(sum libssl.a)" --arg crypto "$(sum libcrypto.a)" \
    '{version: $version, source_sha256: $source, options: $options, ndk: $ndk, api: $api,
      archives: {"libssl.a": $ssl, "libcrypto.a": $crypto}}' >"$DEST/openssl/build.json"
echo "==> $DEST/openssl: OpenSSL $version for arm64, API $api"
