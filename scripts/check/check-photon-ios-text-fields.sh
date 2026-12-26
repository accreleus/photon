#!/usr/bin/env bash
# scripts/check/check-photon-ios-text-fields.sh — text fields on iOS and iPadOS: each keeps its own
# native text, and a secure field keeps none.
#
#   scripts/check/check-photon-ios-text-fields.sh [--no-build] [iphone|ipad ...]
#
# Runs, on a headless simulator of each family (both by default; Simulator.app is never opened):
#   1. gpui-ios's unit tests, which include the native text input over a real UIKit view
#   2. the XCUITest `apple-mobile/xcode/UITests/TextFieldTests.swift` over the `sign-in` fixture seed
#
# --no-build: the Rust library in `apple-mobile/xcode/lib/ios/` is already built (debug, `seed`).
# The simulators (`${PHOTON_SIM_PREFIX:-photon-text-fields}-<family>`) are made here and deleted at
# the end. A heavy build: it is not part of check-photon-macos.sh. Needs Xcode with an iOS runtime,
# xcodegen, and the stable toolchain with `aarch64-apple-ios-sim`.
#
# Where a machine is shared or held for other runs, whoever starts this checks that first: the script
# does not know.
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
SHELL_DIR="$REPO_ROOT/shells/photon"
XCODE="$SHELL_DIR/apple-mobile/xcode"
: "${CARGO_INCREMENTAL:=0}"
export CARGO_INCREMENTAL

build=1 families=()
for arg in "$@"; do
    case "$arg" in
        --no-build) build=0 ;;
        iphone | ipad) families+=("$arg") ;;
        *) sed -n '5p' "${BASH_SOURCE[0]}" >&2; exit 2 ;;
    esac
done
[[ ${#families[@]} -gt 0 ]] || families=(iphone ipad)

# simctl can hang without an error (a simulator stuck in its first boot): every call has a limit.
simctl() {
    local seconds="$1"
    shift
    perl -e 'alarm shift; exec @ARGV or die "exec: $!"' "$seconds" xcrun simctl "$@"
}

# The newest iOS runtime installed and the first device type of family $1 it lists (the newest).
newest() {
    simctl 60 list --json | python3 -I -c '
import json, sys
family = sys.argv[1]
runtimes = [r for r in json.load(sys.stdin)["runtimes"]
            if r.get("platform") == "iOS" and r.get("isAvailable")]
runtimes.sort(key=lambda r: ([int(n) for n in r["version"].split(".")], len(r["supportedDeviceTypes"])))
for runtime in reversed(runtimes):
    kinds = [t["identifier"] for t in runtime["supportedDeviceTypes"] if t.get("productFamily") == family]
    if kinds:
        print(kinds[0], runtime["identifier"])
        break
' "$1"
}

udid=""
cleanup() {
    [[ -n "$udid" ]] || return 0
    simctl 90 shutdown "$udid" >/dev/null 2>&1 || true
    simctl 90 delete "$udid" || true
    udid=""
}
trap cleanup EXIT

if [[ "$build" == 1 ]]; then
    echo "==> the app, over fixtures"
    nice -n 15 "$SHELL_DIR/apple-mobile/build.sh" ios --fake-engine
fi

for family in "${families[@]}"; do
    case "$family" in
        iphone) product=iPhone ;;
        ipad) product=iPad ;;
    esac
    read -r kind runtime <<<"$(newest "$product")"
    [[ -n "$kind" ]] || { echo "check-photon-ios-text-fields: no iOS simulator runtime for $product" >&2; exit 1; }
    echo "==> $family: a simulator"
    udid="$(simctl 60 create "${PHOTON_SIM_PREFIX:-photon-text-fields}-$family" "$kind" "$runtime")"
    simctl 90 boot "$udid"
    simctl 420 bootstatus "$udid" >/dev/null

    echo "==> $family: gpui-ios unit tests"
    (cd "$SHELL_DIR" \
        && IPHONEOS_DEPLOYMENT_TARGET=17.0 \
            CARGO_TARGET_AARCH64_APPLE_IOS_SIM_RUNNER="xcrun simctl spawn $udid" \
            nice -n 15 cargo +stable test --locked -p gpui-ios --target aarch64-apple-ios-sim --lib)

    echo "==> $family: the fields, typed into"
    (cd "$XCODE" && xcodegen generate --quiet \
        && nice -n 15 xcodebuild -project PhotonMobile.xcodeproj -scheme PhotonIOS \
            -configuration Debug -destination "id=$udid" -derivedDataPath build/ios \
            CODE_SIGNING_ALLOWED=NO -parallel-testing-enabled NO test -quiet)
    cleanup
done
echo "==> check-photon-ios-text-fields: passed (${families[*]})"
