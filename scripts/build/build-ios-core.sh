#!/usr/bin/env bash
# Build `quasar-client-core` for iOS and package it as an XCFramework the Apple shells link.
#
# Produces two things, both consumed by `shells/apple-shared/Package.swift`:
#
#   * `shells/apple-shared/Artifacts/QuasarCoreFFI.xcframework` — the Rust staticlib for
#     `aarch64-apple-ios` (device) and `aarch64-apple-ios-sim` (simulator), each paired with the
#     UniFFI-generated C header and a `module.modulemap`. Binary; not tracked in git.
#   * `shells/apple-shared/Sources/QuasarCore/quasar_client_core.swift` — the generated Swift
#     bindings. Text; tracked in git, so the package still resolves for a reader who has not run
#     this script (they only need it before an actual build, for the binary target).
#
# FEATURE PARITY USED TO BE THE WHOLE POINT, and still matters for the *native* libraries: a
# shell must link a staticlib actually built with the features it needs (gstreamer-macos on
# macOS, none yet on iOS -- see `docs/research/ios-media-engine-feasibility-2026-09-03.md`). It no
# longer constrains the *Swift bindings*, though: every `#[uniffi::export]` in `core/` is exported
# unconditionally now (refactor/apple-shared-dedup) -- a build with no media engine linked answers
# with an "unavailable" result (`FfiMediaRuntimeProbe.ok == false`, an empty device list, ...)
# rather than omitting the function -- specifically so bindings generated from ANY feature
# combination describe the SAME FFI surface, which is what let this package's `QuasarCore` target
# become the single one both shells link (see shells/apple-shared/README.md "De-duplication").
# UniFFI verifies this: it checksums every exported item and checks the checksum at module init,
# so a native library missing even an unreachable function is a load-time failure, not a
# lazily-discovered one -- that discipline is what makes "any feature combination" a safe claim
# rather than a hope.
#
# This script still builds bindgen's *host* cdylib with a specific feature set (MACOS_FEATURES,
# the superset macOS needs) rather than leaving it ambiguous, purely so there is one obvious
# source of truth for what the tracked bindings were generated from -- not because a different
# choice would produce a different surface.
#
# ISOLATED TARGET DIRECTORY. Every cargo invocation here uses `--target-dir target/ios`, and that
# is a correctness requirement, not tidiness. the since-removed `scripts/gen-bindings.sh` built the macOS
# `gstreamer-macos` cdylib into the shared `target/debug/`. If the two scripts run concurrently —
# or if gen-bindings.sh merely ran last — bindgen here would read *that* library and emit iOS
# bindings describing the macOS media surface (`FfiMediaRuntimeProbe` and friends), which the iOS
# app does not link. The reviewer of PR #108 reproduced exactly that. A private target directory
# makes it impossible.
#
# Usage: scripts/build/build-ios-core.sh [--release] [--skip-bindings] [--check]
#   --release        build the staticlibs (and the bindgen library) with `--release`
#   --skip-bindings  only rebuild the staticlibs + xcframework, leave the Swift bindings alone
#   --check          regenerate the bindings into a temp dir and diff them against the tracked
#                    shells/apple-shared/Sources/QuasarCore/quasar_client_core.swift instead of
#                    writing anything; exits non-zero if they have drifted. Deliberately cheap:
#                    it needs neither the iOS Rust targets nor Xcode, because it only builds the
#                    host cdylib bindgen reads. This is the CI gate.
#
# Requires: cargo with the `aarch64-apple-ios` and `aarch64-apple-ios-sim` targets installed
# (`rustup target add aarch64-apple-ios aarch64-apple-ios-sim`), and a full Xcode for
# `xcodebuild -create-xcframework`. Neither is needed for `--check`.
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
# shellcheck source=scripts/lib/log.sh
source "$REPO_ROOT/scripts/lib/log.sh"
photon_log "$@"
cd "$REPO_ROOT"

LIB_NAME="quasar_client_core"
CRATE="quasar-client-core"
# Default features only — see the header. Empty means "whatever `[features] default` is".
IOS_FEATURES=""
# The macOS slice (refactor/apple-shared-dedup): native GStreamer/VideoToolbox playback, the same
# feature the macOS shell has always built with (formerly scripts/gen-bindings.sh --media,
# scripts/dev/dev-app.sh). Single-arch (Apple Silicon only), matching this repo's other macOS build
# scripts (`ARCH="${ARCH:-arm64}"` in scripts/dev/dev-app.sh) -- there is no Intel Mac in this
# project's support matrix to build a second slice for.
MACOS_TARGET="aarch64-apple-darwin"
MACOS_FEATURES="gstreamer-macos"
SHARED_DIR="shells/apple-shared"
ARTIFACT_DIR="$SHARED_DIR/Artifacts"
XCFRAMEWORK="$ARTIFACT_DIR/QuasarCoreFFI.xcframework"
CORE_SWIFT_DIR="$SHARED_DIR/Sources/QuasarCore"
# See "ISOLATED TARGET DIRECTORY" above: never the shared `target/`, which other cargo builds fill
# with a `gstreamer-macos` build of the same library.
IOS_TARGET_DIR="target/ios"

# The app's deployment target, and it has to be stated here too. Rust honours the minimum in the
# target triple, but the C in our dependency tree (ring's asm and libcrypto shims) is compiled by
# `cc`, which defaults to the *SDK* version when nothing says otherwise — so the archive ends up
# full of objects marked iOS 26.5 and the linker warns, once per object, that the app is being
# linked at 17.0 against objects built for something newer. Keep this equal to
# IPHONEOS_DEPLOYMENT_TARGET in shells/ios/Photon.xcodeproj.
IOS_DEPLOYMENT_TARGET="17.0"
export IPHONEOS_DEPLOYMENT_TARGET="$IOS_DEPLOYMENT_TARGET"
# Same reason for the macOS slice: without it `swift build` warns once per ring object that it was
# "built for newer 'macOS' version (27.0) than being linked (13.0)". Keep this equal to
# `.macOS(.v13)` in shells/macos/Package.swift and shells/apple-shared/Package.swift.
#
# Host proc-macros and build scripts see MACOSX_DEPLOYMENT_TARGET too, and that trips an Apple
# linker bug: ld 27037.1 (Xcode 27) enables chained fixups at a deployment target of 12.0 or
# higher, and combined with `-S` (rustc's default `-C strip=debuginfo` in release) it corrupts the
# LINKEDIT string pool. The proc-macro dylib then fails to load ("mis-aligned LINKEDIT string
# pool", or E0463 "can't find crate for `time_macros`"). Turning strip off for the build-override
# profile, which covers exactly the proc-macros and build scripts, avoids it and leaves the
# staticlib objects (never linked during the cargo build) at the deployment target.
MACOS_DEPLOYMENT_TARGET="13.0"
export MACOSX_DEPLOYMENT_TARGET="$MACOS_DEPLOYMENT_TARGET"
export CARGO_PROFILE_RELEASE_BUILD_OVERRIDE_STRIP=none

PROFILE="debug"
# Spelled as an explicit `--profile` rather than an empty array: under `set -u`, bash 3.2 (the
# system bash) treats `"${EMPTY[@]}"` as an unbound variable.
CARGO_PROFILE_FLAGS=(--profile dev)
GEN_BINDINGS="yes"
CHECK_MODE="no"
for arg in "$@"; do
  case "$arg" in
    --release)
      PROFILE="release"
      CARGO_PROFILE_FLAGS=(--profile release)
      ;;
    --skip-bindings) GEN_BINDINGS="no" ;;
    --check) CHECK_MODE="yes" ;;
    *)
      echo "ERROR: unrecognized option '$arg'" >&2
      exit 2
      ;;
  esac
done
if [[ "$CHECK_MODE" == "yes" && "$GEN_BINDINGS" == "no" ]]; then
  echo "ERROR: --check and --skip-bindings ask for opposite things" >&2
  exit 2
fi

# Prerequisites for producing the xcframework. `--check` needs none of them: it only builds the
# host cdylib bindgen reads, so it runs anywhere cargo does.
if [[ "$CHECK_MODE" == "no" ]]; then
  # `xcodebuild -create-xcframework` is not in the Command Line Tools. Point at a full Xcode when
  # the active developer directory is the CLT one, rather than failing with xcodebuild's own
  # opaque error.
  if [[ -z "${DEVELOPER_DIR:-}" ]] && [[ "$(xcode-select -p 2>/dev/null || true)" == *CommandLineTools* ]]; then
    if [[ -d /Applications/Xcode.app/Contents/Developer ]]; then
      export DEVELOPER_DIR=/Applications/Xcode.app/Contents/Developer
      echo "==> xcode-select points at the Command Line Tools; using DEVELOPER_DIR=$DEVELOPER_DIR"
    else
      echo "ERROR: a full Xcode is required for -create-xcframework, and none was found at" >&2
      echo "       /Applications/Xcode.app. Set DEVELOPER_DIR to your Xcode's Developer dir." >&2
      exit 1
    fi
  fi

  INSTALLED_TARGETS="$(rustup target list --installed)"
  MISSING=()
  for target in aarch64-apple-ios aarch64-apple-ios-sim "$MACOS_TARGET"; do
    if ! grep -qx "$target" <<<"$INSTALLED_TARGETS"; then
      MISSING+=("$target")
    fi
  done
  if [[ ${#MISSING[@]} -gt 0 ]]; then
    echo "ERROR: missing Rust target(s): ${MISSING[*]}" >&2
    echo "       Install them with: rustup target add ${MISSING[*]}" >&2
    exit 1
  fi
fi

cargo_build() {
  # $1 = rust target triple
  local target="$1"
  echo "==> Building $CRATE staticlib for $target ($PROFILE, default features)"
  if [[ -n "$IOS_FEATURES" ]]; then
    cargo build -p "$CRATE" --target "$target" --target-dir "$IOS_TARGET_DIR" \
      --features "$IOS_FEATURES" "${CARGO_PROFILE_FLAGS[@]}"
  else
    cargo build -p "$CRATE" --target "$target" --target-dir "$IOS_TARGET_DIR" \
      "${CARGO_PROFILE_FLAGS[@]}"
  fi
}

DEVICE_LIB="$IOS_TARGET_DIR/aarch64-apple-ios/$PROFILE/lib${LIB_NAME}.a"
SIM_LIB="$IOS_TARGET_DIR/aarch64-apple-ios-sim/$PROFILE/lib${LIB_NAME}.a"
MACOS_LIB="$IOS_TARGET_DIR/$MACOS_TARGET/$PROFILE/lib${LIB_NAME}.a"

if [[ "$CHECK_MODE" == "no" ]]; then
  cargo_build aarch64-apple-ios
  cargo_build aarch64-apple-ios-sim
  echo "==> Building $CRATE staticlib for $MACOS_TARGET ($PROFILE, $MACOS_FEATURES)"
  cargo build -p "$CRATE" --target "$MACOS_TARGET" --target-dir "$IOS_TARGET_DIR" \
    --features "$MACOS_FEATURES" "${CARGO_PROFILE_FLAGS[@]}"
  for lib in "$DEVICE_LIB" "$SIM_LIB" "$MACOS_LIB"; do
    if [[ ! -f "$lib" ]]; then
      echo "ERROR: expected staticlib not found at $lib" >&2
      exit 1
    fi
  done
fi

# --- headers + Swift bindings ---------------------------------------------------------------
# Bindgen reads metadata from a *host* cdylib. It must carry the same features as the iOS
# staticlibs above, or the Swift it emits will not match the symbols the app links.
BINDGEN_DIR="$(mktemp -d)"
HEADER_DIR="$(mktemp -d)"
cleanup() { rm -rf "$BINDGEN_DIR" "$HEADER_DIR"; }
trap cleanup EXIT

echo "==> Building the host cdylib for bindgen ($MACOS_FEATURES -- the surface is feature-invariant, see above; this just picks one obvious source of truth)"
cargo build -p "$CRATE" --target-dir "$IOS_TARGET_DIR" --features "$MACOS_FEATURES" \
  "${CARGO_PROFILE_FLAGS[@]}"
HOST_DYLIB="$IOS_TARGET_DIR/$PROFILE/lib${LIB_NAME}.dylib"
if [[ ! -f "$HOST_DYLIB" ]]; then
  echo "ERROR: host cdylib not found at $HOST_DYLIB" >&2
  exit 1
fi

echo "==> Generating Swift bindings + C header from $HOST_DYLIB"
CLI_FEATURES="cli,$MACOS_FEATURES"
cargo run --features "$CLI_FEATURES" --bin uniffi-bindgen --target-dir "$IOS_TARGET_DIR" \
  "${CARGO_PROFILE_FLAGS[@]}" -- \
  generate --library "$HOST_DYLIB" --language swift --out-dir "$BINDGEN_DIR"

# Trailing whitespace on generated artifacts makes every regeneration a diff even when the API is
# unchanged (BLD-05).
sed -i '' -E 's/[[:space:]]+$//' "$BINDGEN_DIR"/*FFI.h "$BINDGEN_DIR"/*.swift

# Xcode resolves `import quasar_client_coreFFI` from a `module.modulemap` at the root of the
# xcframework slice's Headers directory. UniFFI names the file `<module>FFI.modulemap`; rename it.
cp "$BINDGEN_DIR"/*FFI.h "$HEADER_DIR"/
GENERATED_MODULEMAP="$(ls "$BINDGEN_DIR"/*FFI.modulemap 2>/dev/null || true)"
if [[ -z "$GENERATED_MODULEMAP" ]]; then
  echo "ERROR: uniffi-bindgen emitted no modulemap; the C module would not be importable" >&2
  exit 1
fi
cp "$GENERATED_MODULEMAP" "$HEADER_DIR/module.modulemap"

# --- check mode: diff, write nothing ---------------------------------------------------------
if [[ "$CHECK_MODE" == "yes" ]]; then
  echo "==> Checking the generated bindings against the tracked ones (no write)"
  GENERATED_SWIFT="$(ls "$BINDGEN_DIR"/*.swift)"
  TRACKED_SWIFT="$CORE_SWIFT_DIR/$(basename "$GENERATED_SWIFT")"
  if [[ ! -f "$TRACKED_SWIFT" ]]; then
    echo "ERROR: no tracked bindings at $TRACKED_SWIFT" >&2
    exit 1
  fi
  if ! diff -u "$TRACKED_SWIFT" "$GENERATED_SWIFT"; then
    echo "ERROR: the tracked iOS bindings have drifted from a fresh regeneration." >&2
    echo "       Regenerate with: scripts/build/build-ios-core.sh" >&2
    exit 1
  fi
  echo "==> No drift: $TRACKED_SWIFT matches a fresh default-features regeneration."
  exit 0
fi

# --- xcframework -----------------------------------------------------------------------------
echo "==> Packaging $XCFRAMEWORK"
mkdir -p "$ARTIFACT_DIR"
# -create-xcframework refuses to write over an existing bundle, so this is what makes the script
# idempotent rather than a one-shot.
rm -rf "$XCFRAMEWORK"
xcodebuild -create-xcframework \
  -library "$DEVICE_LIB" -headers "$HEADER_DIR" \
  -library "$SIM_LIB" -headers "$HEADER_DIR" \
  -library "$MACOS_LIB" -headers "$HEADER_DIR" \
  -output "$XCFRAMEWORK"

if [[ "$GEN_BINDINGS" == "yes" ]]; then
  echo "==> Placing Swift bindings in $CORE_SWIFT_DIR"
  mkdir -p "$CORE_SWIFT_DIR"
  rm -f "$CORE_SWIFT_DIR"/*.swift
  cp "$BINDGEN_DIR"/*.swift "$CORE_SWIFT_DIR"/
  ls -1 "$CORE_SWIFT_DIR"
else
  echo "==> --skip-bindings: left $CORE_SWIFT_DIR untouched"
fi

echo "==> Done. Slices:"
ls -1 "$XCFRAMEWORK"
