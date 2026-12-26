#!/usr/bin/env bash
# scripts/check/check-photon-android.sh — the Android app (shells/photon/android) still compiles.
#
#   scripts/check/check-photon-android.sh
#
# `cargo check` for aarch64-linux-android, with the features of the debug APK, with none, and with
# core's media engine, then of core's tests with that engine. It links nothing, so it needs no
# emulator, Gradle or GStreamer. The crate is empty on any other target, so the macOS gate and the
# portable check do not see a break in it.
#
# Needs ANDROID_HOME with the NDK that scripts/build/photon-build.sh pins (or another NDK in
# ANDROID_NDK_HOME), and the target for the pinned toolchain:
#   rustup target add aarch64-linux-android --toolchain 1.100.0
set -euo pipefail

: "${CARGO_INCREMENTAL:=0}"
export CARGO_INCREMENTAL

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
TOOLCHAIN="${PHOTON_RUST_TOOLCHAIN:-1.100.0}"
TARGET=aarch64-linux-android

pinned() { sed -n "s/^$1=//p" "$REPO_ROOT/scripts/build/photon-build.sh"; }
version="$(pinned ANDROID_NDK)"
api="$(pinned ANDROID_API)"
if [[ -z "$version" || -z "$api" ]]; then
    echo "check-photon-android.sh: photon-build.sh names no ANDROID_NDK or ANDROID_API" >&2
    exit 1
fi

ndk="${ANDROID_HOME:-}/ndk/$version"
if [[ ! -d "$ndk" ]]; then
    ndk="${ANDROID_NDK_HOME:-}"
    if [[ ! -d "$ndk" ]]; then
        echo "check-photon-android.sh: no NDK $version in ANDROID_HOME, and no ANDROID_NDK_HOME" >&2
        echo "  (run: scripts/build/photon-build.sh doctor android)" >&2
        exit 1
    fi
    echo "NDK $version is not installed; using ANDROID_NDK_HOME" >&2
fi

# The NDK's macOS tools are under darwin-x86_64 on Apple Silicon too.
case "$(uname -s)" in
    Darwin) host=darwin-x86_64 ;;
    *) host=linux-x86_64 ;;
esac
bin="$ndk/toolchains/llvm/prebuilt/$host/bin"
# Some dependencies compile C or C++ even for `cargo check`.
export CC_aarch64_linux_android="$bin/$TARGET$api-clang"
export CXX_aarch64_linux_android="$bin/$TARGET$api-clang++"
export AR_aarch64_linux_android="$bin/llvm-ar"
"$CC_aarch64_linux_android" --version

cd "$REPO_ROOT/shells/photon"
echo "==> [photon-android 1] the debug APK's features"
cargo "+$TOOLCHAIN" check --locked --target "$TARGET" -p photon-android --features seed,fake-engine
echo "==> [photon-android 2] no features"
cargo "+$TOOLCHAIN" check --locked --target "$TARGET" -p photon-android
echo "==> [photon-android 3] core's media engine"
# shellcheck source=scripts/lib/android-gstreamer-env.sh
. "$REPO_ROOT/scripts/lib/android-gstreamer-env.sh"
android_gstreamer_env "$REPO_ROOT"
cargo "+$TOOLCHAIN" check --locked --target "$TARGET" -p photon-android --features seed,gstreamer
echo "==> [photon-android 4] core's tests with its media engine"
cd "$REPO_ROOT"
cargo "+$TOOLCHAIN" check --locked --target "$TARGET" -p quasar-client-core --no-default-features \
    --features http-client,artwork,webtransport,gstreamer-android --tests
echo "photon-android: ok"
