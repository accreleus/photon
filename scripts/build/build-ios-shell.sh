#!/usr/bin/env bash
# Build the iOS app bundle for the simulator and/or a device, unsigned.
#
# WHY IT USES `-target` AND NOT `-scheme`. The usual invocation is
#
#   xcodebuild -scheme 'Photon iOS' -destination 'generic/platform=iOS Simulator' build
#
# and that is what to run wherever it runs. It requires Xcode to have the iOS *platform*
# registered, which is a separate thing from having the iOS SDK: on a machine with the SDK but no
# installed platform (no simulator runtime downloaded), every iOS destination is reported
# ineligible with "iOS 26.5 is not installed" and the build stops before it reads a source file.
# The target-based invocation below performs no destination resolution — it takes the SDK
# directly — and produces the same product: a real, validated `Photon.app`, Info.plist merged and
# all. What it cannot do is run or test that product, which is exactly the part that needs a
# device or a simulator runtime.
#
# Usage: scripts/build/build-ios-shell.sh [device|simulator|both] [Debug|Release]
#   (defaults: both, Debug)
#
# Requires: scripts/build/build-ios-core.sh to have run — the app links its XCFramework.
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
# shellcheck source=scripts/lib/log.sh
source "$REPO_ROOT/scripts/lib/log.sh"
photon_log "$@"
cd "$REPO_ROOT"

# A full Xcode is required; the Command Line Tools carry no iOS SDK and no xcodebuild.
if [[ -z "${DEVELOPER_DIR:-}" ]] && [[ "$(xcode-select -p 2>/dev/null || true)" == *CommandLineTools* ]]; then
  if [[ -d /Applications/Xcode.app/Contents/Developer ]]; then
    export DEVELOPER_DIR=/Applications/Xcode.app/Contents/Developer
    echo "==> xcode-select points at the Command Line Tools; using DEVELOPER_DIR=$DEVELOPER_DIR"
  else
    echo "ERROR: a full Xcode with the iOS SDKs is required, and none was found at" >&2
    echo "       /Applications/Xcode.app. Set DEVELOPER_DIR to your Xcode's Developer dir." >&2
    exit 1
  fi
fi

XCFRAMEWORK="shells/apple-shared/Artifacts/QuasarCoreFFI.xcframework"
PROJECT="shells/ios/Photon.xcodeproj"
TARGET="Photon iOS"
BUILD_ROOT="target/ios-app"

WHICH="${1:-both}"
CONFIGURATION="${2:-Debug}"

if [[ ! -d "$XCFRAMEWORK" ]]; then
  echo "ERROR: $XCFRAMEWORK is missing. Run scripts/build/build-ios-core.sh first." >&2
  exit 1
fi

build_sdk() {
  local sdk="$1"
  echo "==> Building '$TARGET' ($CONFIGURATION) for -sdk $sdk"
  # Unsigned: this is a compile-and-assemble check, and signing needs a team and a provisioning
  # profile CI does not have. Installing on a device is a separate, signed step.
  xcodebuild \
    -project "$PROJECT" \
    -target "$TARGET" \
    -configuration "$CONFIGURATION" \
    -sdk "$sdk" \
    -arch arm64 \
    SYMROOT="$REPO_ROOT/$BUILD_ROOT/sym-$sdk" \
    OBJROOT="$REPO_ROOT/$BUILD_ROOT/obj-$sdk" \
    CODE_SIGNING_ALLOWED=NO \
    build
}

case "$WHICH" in
  simulator) build_sdk iphonesimulator ;;
  device) build_sdk iphoneos ;;
  both)
    build_sdk iphonesimulator
    build_sdk iphoneos
    ;;
  *)
    echo "ERROR: expected device, simulator or both; got '$WHICH'" >&2
    exit 2
    ;;
esac

echo "==> Done. Products under $BUILD_ROOT/"
