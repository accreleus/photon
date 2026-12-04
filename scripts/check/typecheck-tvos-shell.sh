#!/usr/bin/env bash
# Typecheck the tvOS shell's sources without an Xcode build.
#
# The tvOS app can't be built routinely here: it needs the tvOS GStreamer fetch, and the
# QuasarCoreFFI.xcframework carries no tvOS slice. This script still catches Swift breakage in
# tvOS when the shared code (QuasarCore bindings, QuasarPlayerKit) changes:
#   1. emit QuasarCore and QuasarPlayerKit as modules for the tvOS simulator SDK, using the macOS
#      slice's C headers (the FFI header is target-neutral);
#   2. `swiftc -typecheck` every shells/tvos/Photon source against them, the way the tvOS
#      project compiles it (QuasarGamepadMapping's sources compiled in directly, not imported).
# Nothing is linked, so it cannot catch missing symbols or GStreamer/link problems.
#
# Requires: a full Xcode with the tvOS SDK, and scripts/build/build-ios-core.sh run first (for the
# xcframework headers and the generated Swift bindings).
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
# shellcheck source=scripts/lib/log.sh
source "$REPO_ROOT/scripts/lib/log.sh"
photon_log "$@"
cd "$REPO_ROOT"

# A full Xcode is required; the Command Line Tools carry no tvOS SDK. Same rule as build-ios-shell.sh.
if [[ -z "${DEVELOPER_DIR:-}" ]] && [[ "$(xcode-select -p 2>/dev/null || true)" == *CommandLineTools* ]]; then
    if [[ -d /Applications/Xcode.app/Contents/Developer ]]; then
        export DEVELOPER_DIR=/Applications/Xcode.app/Contents/Developer
        echo "==> xcode-select points at the Command Line Tools; using DEVELOPER_DIR=$DEVELOPER_DIR"
    else
        echo "ERROR: a full Xcode with the tvOS SDK is required, and none was found at" >&2
        echo "       /Applications/Xcode.app. Set DEVELOPER_DIR to your Xcode's Developer dir." >&2
        exit 1
    fi
fi
if ! xcrun --sdk appletvsimulator --show-sdk-path >/dev/null 2>&1; then
    echo "ERROR: tvOS simulator SDK not found; install it in Xcode or set DEVELOPER_DIR." >&2
    exit 1
fi
for dir in shells/apple-shared/Sources/QuasarCore shells/apple-shared/Sources/QuasarPlayerKit \
    shells/macos/Sources/QuasarGamepadMapping shells/tvos/Photon; do
    if [[ ! -d "$dir" ]]; then
        echo "ERROR: $dir is missing." >&2
        exit 1
    fi
done
OUT="$REPO_ROOT/build/tvos-typecheck"
HDR="$REPO_ROOT/shells/apple-shared/Artifacts/QuasarCoreFFI.xcframework/macos-arm64/Headers"
if [[ ! -d "$HDR" ]]; then
    echo "ERROR: $HDR is missing; run scripts/build/build-ios-core.sh first." >&2
    exit 1
fi
rm -rf "$OUT"; mkdir -p "$OUT"
SDK="$(xcrun --sdk appletvsimulator --show-sdk-path)"
TARGET=arm64-apple-tvos17.0-simulator
SC=(xcrun --sdk appletvsimulator swiftc -sdk "$SDK" -target "$TARGET" -parse-as-library)

echo "==> QuasarCore (tvOS)"
"${SC[@]}" -emit-module -module-name QuasarCore -I "$HDR" \
    shells/apple-shared/Sources/QuasarCore/*.swift \
    -emit-module-path "$OUT/QuasarCore.swiftmodule"

echo "==> QuasarPlayerKit (tvOS)"
KIT=(); while IFS= read -r f; do KIT+=("$f"); done < <(find shells/apple-shared/Sources/QuasarPlayerKit -name '*.swift' | sort)
if (( ${#KIT[@]} == 0 )); then echo "ERROR: no QuasarPlayerKit sources found." >&2; exit 1; fi
"${SC[@]}" -emit-module -module-name QuasarPlayerKit -I "$OUT" -I "$HDR" "${KIT[@]}" \
    -emit-module-path "$OUT/QuasarPlayerKit.swiftmodule"

echo "==> tvOS app sources"
APP=(); while IFS= read -r f; do APP+=("$f"); done < <(find shells/tvos/Photon -name '*.swift' | sort)
if (( ${#APP[@]} == 0 )); then echo "ERROR: no tvOS app sources found." >&2; exit 1; fi
"${SC[@]}" -typecheck -I "$OUT" -I "$HDR" "${APP[@]}" shells/macos/Sources/QuasarGamepadMapping/*.swift
echo "==> tvOS typecheck PASSED"
