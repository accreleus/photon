#!/usr/bin/env bash
# scripts/build/build-openssl.sh — OpenSSL as static libraries, for the media library of one platform.
#
#   scripts/build/build-openssl.sh <target> <folder>
#
# Targets:
#   android-arm64                              needs ANDROID_HOME with the NDK of scripts/build/photon-build.sh
#   ios-arm64, ios-arm64-simulator,
#   tvos-arm64, tvos-arm64-simulator           need Xcode with the platform's SDK
#
# Downloads the release that docs/licenses/openssl-lock.json names, refuses another SHA-256, and builds it
# unmodified with the lock's options: without the parts that no media library here uses. <folder> gets
# lib/libssl.a, lib/libcrypto.a and build.json, which says what they were made from and with.
# PHOTON_DOWNLOAD_CACHE names a folder that may already have the archive.
#
# <folder>/lib and <folder>/work are deleted first, so give it a folder of its own.
#
# To add a target, add a case below. It sets what differs between platforms and nothing else.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
LOCK="$ROOT/docs/licenses/openssl-lock.json"
# shellcheck source=scripts/lib/locked-download.sh
source "$ROOT/scripts/lib/locked-download.sh"
[[ $# == 2 ]] || { echo "usage: build-openssl.sh <target> <folder>" >&2; exit 2; }
target="$1"
mkdir -p "$2"
dest="$(cd "$2" && pwd)"
command -v jq >/dev/null || { echo "build-openssl.sh: jq is not installed" >&2; exit 1; }

# OpenSSL's Configure takes these from the environment, and build.json would not say so. A target may set
# its own below.
unset AR ARFLAGS AS ASFLAGS CC CFLAGS CPP CPPDEFINES CPPFLAGS CPPINCLUDES CROSS_COMPILE CROSS_SYSROOT CXX CXXFLAGS LD \
    LDFLAGS LDLIBS MAKEFLAGS NM OBJCOPY OPENSSL_LOCAL_CONFIG_DIR RANLIB "${!__CNF_@}"

# configure  OpenSSL's own name of the platform and processor
# lowest     the lowest version of the system that the library runs on
# flags      what tells the compiler that version, and anything else of the target's
# tools      the folder with the compiler, first in PATH; empty for the one that is there
# compiler   the command of the compiler, for build.json
# toolkit    what the compiler comes with and its version, for build.json
# For Apple's systems CC is set too: it goes before the compiler that OpenSSL's own target names.
flags=()
tools=""
apple() { # <SDK> <platform in project.yml> <clang's option for the lowest version>
    lowest="$(sed -n "s/^    $2: \"\(.*\)\"$/\1/p" "$ROOT/shells/photon/apple-mobile/xcode/project.yml")"
    [[ -n "$lowest" ]] || { echo "build-openssl.sh: project.yml has no lowest version for $2" >&2; exit 1; }
    xcrun --sdk "$1" --show-sdk-path >/dev/null || exit 1
    flags=("$3=$lowest")
    compiler=(xcrun -sdk "$1" cc)
    toolkit="$(xcodebuild -version | paste -sd' ' -), $1 SDK $(xcrun --sdk "$1" --show-sdk-version)"
    export CC="${compiler[*]}" ZERO_AR_DATE=1 # no time of the build in the archives
    unset IPHONEOS_DEPLOYMENT_TARGET TVOS_DEPLOYMENT_TARGET MACOSX_DEPLOYMENT_TARGET SDKROOT
}
case "$target" in
    android-arm64)
        setting() { sed -n "s/^$1=//p" "$ROOT/scripts/build/photon-build.sh"; }
        configure=android-arm64
        lowest="$(setting ANDROID_API)"
        flags=("-D__ANDROID_API__=$lowest")
        ndk="$(setting ANDROID_NDK)"
        export ANDROID_NDK_ROOT="${ANDROID_NDK_HOME:-${ANDROID_HOME:-}/ndk/$ndk}"
        [[ -d "$ANDROID_NDK_ROOT" ]] || { echo "build-openssl.sh: no NDK $ndk in ANDROID_HOME" >&2; exit 1; }
        found="$(sed -n 's/^Pkg\.Revision *= *//p' "$ANDROID_NDK_ROOT/source.properties")"
        [[ "$found" == "$ndk" ]] || { echo "build-openssl.sh: $ANDROID_NDK_ROOT is NDK $found, wanted is $ndk" >&2; exit 1; }
        host=("$ANDROID_NDK_ROOT"/toolchains/llvm/prebuilt/*/bin)
        tools="${host[0]}"
        compiler=(clang)
        toolkit="NDK $found"
        ;;
    ios-arm64)
        configure=ios64-xcrun
        apple iphoneos iOS -miphoneos-version-min
        ;;
    ios-arm64-simulator)
        configure=iossimulator-arm64-xcrun
        apple iphonesimulator iOS -mios-simulator-version-min
        ;;
    # OpenSSL names no target for tvOS. The two for iOS say how code for this processor is built with Apple's
    # tools, and nothing else that differs on tvOS: the SDK and the lowest version are given here.
    tvos-arm64)
        configure=ios64-xcrun
        apple appletvos tvOS -mtvos-version-min
        ;;
    tvos-arm64-simulator)
        configure=iossimulator-arm64-xcrun
        apple appletvsimulator tvOS -mtvos-simulator-version-min
        ;;
    *)
        echo "build-openssl.sh: no target $target" >&2
        exit 2
        ;;
esac
[[ -z "$tools" ]] || export PATH="$tools:$PATH"

archive="$(locked_download "$(jq -er .url "$LOCK")" "$(jq -er .sha256 "$LOCK")" "$dest")"
version="$(jq -er .version "$LOCK")"
work="$dest/work"
rm -rf "$work"
mkdir -p "$work/source" "$work/build"
tar -xf "$archive" -C "$work/source" --strip-components 1
have="$(sed -n 's/^MAJOR=//p; s/^MINOR=//p; s/^PATCH=//p' "$work/source/VERSION.dat" | paste -sd. -)"
[[ "$have" == "$version" ]] || { echo "build-openssl.sh: the source is $have, the lock has $version" >&2; exit 1; }
options=()
while IFS= read -r option; do options+=("$option"); done < <(jq -r '.options[]' "$LOCK")

# The library keeps a build time, folders and its compiler line. The time is the release's, and the folders
# name no machine.
SOURCE_DATE_EPOCH="$(python3 -c 'import calendar, re, sys, time
date = re.search(r"RELEASE_DATE=\"(.*)\"", open(sys.argv[1]).read())[1]
print(calendar.timegm(time.strptime(date, "%d %b %Y")))' "$work/source/VERSION.dat")"
export SOURCE_DATE_EPOCH

cd "$work/build"
perl ../source/Configure "$configure" ${flags[@]+"${flags[@]}"} --release \
    --prefix=/usr/local --openssldir=/usr/local/ssl --libdir=lib "${options[@]}" >configure.log
make -j "${JOBS:-8}" build_libs >make.log 2>&1 || { tail -40 make.log >&2; exit 1; }

rm -rf "${dest:?}/lib"
mkdir -p "$dest/lib"
cp libssl.a libcrypto.a "$dest/lib/"
sum() { shasum -a 256 "$1" | cut -d' ' -f1; }
jq -n --arg version "$version" --arg source "$(jq -r .sha256 "$LOCK")" --argjson options "$(jq .options "$LOCK")" \
    --arg target "$target" --arg lowest "$lowest" --arg compiler "$("${compiler[@]}" --version | head -1)" \
    --arg toolkit "$toolkit" \
    --arg ssl "$(sum libssl.a)" --arg crypto "$(sum libcrypto.a)" \
    '{version: $version, source_sha256: $source, options: $options, target: $target, lowest_system: $lowest,
      compiler: $compiler, toolkit: $toolkit, archives: {"libssl.a": $ssl, "libcrypto.a": $crypto}}' >"$dest/build.json"
echo "==> $dest: OpenSSL $version for $target, from version $lowest of the system on"
