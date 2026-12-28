#!/usr/bin/env bash
# scripts/check/check-photon-android.sh — the Android app (shells/photon/android) still compiles, and
# the rules of its vendored backend (third_party/gpui_android) still hold.
#
#   scripts/check/check-photon-android.sh
#
#   1. The backend's unit tests in the files that stand alone, with `rustc` on this machine: what is
#      typed, the input method's connection, keys and layouts, a screen reader's cursor, the life
#      cycle, insets and font weights. No other gate runs them. Cargo cannot: it has the crate in its
#      graph for Android only.
#   2. `cargo check` for aarch64-linux-android, with the features of the debug APK, with none, and with
#      core's media engine (3), then of core's tests with that engine (4). It links nothing, so it needs
#      no emulator, Gradle or GStreamer. The crate is empty on any other target, so the macOS gate and
#      the portable check do not see a break in it.
#   5. The backend's other tests still compile. They run on an emulator only
#      (docs/testing/android-test-plan.md).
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

echo "==> [photon-android 1] the backend's rules"
backend="$REPO_ROOT/third_party/gpui_android/src"
alone="event_stages font_weight insets key_layout lifecycle raw_input reader_cursor text_input"
needs_crates="accessibility lib momentum packages platform_view"
tests="$(mktemp -d)"
trap 'rm -rf "$tests"' EXIT
for file in "$backend"/*.rs; do
    name="$(basename "$file" .rs)"
    grep -q '#\[test\]' "$file" || continue
    case " $needs_crates " in *" $name "*) continue ;; esac
    case " $alone " in
        *" $name "*) ;;
        *)
            echo "check-photon-android.sh: $name.rs has tests; add it to \`alone\` or \`needs_crates\`" >&2
            exit 1
            ;;
    esac
done
# check-tests-have-a-gate.py reads this loop.
for name in $alone; do
    echo "$name"
    rustc "+$TOOLCHAIN" --edition 2024 --test "$backend/$name.rs" -o "$tests/$name"
    "$tests/$name" --quiet
done
echo "text_input, with a field that tells its text"
GPUI_TEXT_KNOWN=1 "$tests/text_input" --quiet

cd "$REPO_ROOT/shells/photon"
echo "==> [photon-android 2] the debug APK's features"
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
echo "==> [photon-android 5] the backend's tests for Android"
(cd "$REPO_ROOT/shells/photon" && cargo "+$TOOLCHAIN" check --locked --target "$TARGET" -p gpui-android --tests)
echo "photon-android: ok"
