#!/usr/bin/env bash
# scripts/dev/dev-app.sh — LOCAL dev build of the macOS shell into a runnable .app.
#
# This is NOT the release path (that is scripts/release/package-macos.sh: Developer ID +
# notarize + staple + .dmg). This assembles an ad-hoc-runnable bundle for live testing
# on the build machine only.
#
# WHY A STABLE SIGNING IDENTITY MATTERS HERE
# ──────────────────────────────────────────
# An ad-hoc signature's "designated requirement" is the binary's cdhash, which changes
# on every rebuild. macOS binds Keychain-item ACLs and the application-firewall
# "allow incoming connections" decision to that requirement — so every ad-hoc rebuild
# looks like a brand-new app and macOS re-prompts for the Keychain password (once per
# stored item — and we store a token + credentials per server) and for network access.
#
# A self-signed identity ("Quasar Dev") stabilizes the designated requirement, but
# NOT necessarily existing Keychain partition ACLs: these can retain individual
# cdhash values when there is no Apple Team ID. "Always Allow" therefore does not survive all rebuilds. Use an
# Apple-issued identity via DEV_IDENTITY to preserve access across builds. Photon fails
# closed without prompting when an old item does not authorize the new build.
# See docs/keychain-development.md. scripts/dev/dev-cert.sh supplies only the local fallback.
#
# --run: build as usual, then `exec` the built binary directly instead of just printing
# where it landed. This is for the PHOTON_DEV_* dev-login path (see AGENTS.md "Live test
# rigs") — `open Photon.app` launches through LaunchServices, a separate process that does
# NOT inherit the invoking shell's environment, so PHOTON_DEV_API/PHOTON_DEV_TOKEN/
# PHOTON_DEV_TLS_SHA256 set on this script's own invocation would never reach the app.
# `exec` replaces this script's process image in place, keeping its environment intact.
#
# ISOLATION FROM THE REAL INSTALL (ACC-135)
# ─────────────────────────────────────────
# A dev launch must not read, create or alter the owner's real Keychain items or defaults, so the
# default launch is isolated twice over:
#   * UserDefaults: the bundle id defaults to com.quasar.photon.dev (not com.quasar.photon).
#     UserDefaults.standard is keyed by the bundle id, so ~/Library/Preferences/<id>.plist is a
#     different domain from the real app's. (Verified: every defaults read in the shells goes
#     through UserDefaults.standard; none uses an app group or a hard-coded suite.)
#   * Keychain: because this build defines PHOTON_DEV_TOOLS, Keychain.swift appends
#     `.dev.<namespace>` to every service name (token, credentials, securitypolicy, devicekey).
#     The namespace is $PHOTON_KEYCHAIN_NAMESPACE (default: the bundle id). It is embedded in the
#     app's Info.plist (PhotonKeychainNamespace), so a LaunchServices `open` stays isolated even
#     though it does not inherit this shell's environment; it is also exported for --run. A
#     release build (neither PHOTON_DEV_TOOLS nor DEBUG) keeps the exact release names: compile-time.
# With the defaults the dev items are therefore `com.quasar.photon.token.dev.com.quasar.photon.dev`
# and likewise `.credentials.`, `.securitypolicy.`, `.devicekey.`. To clean them up:
#   for k in token credentials securitypolicy devicekey; do
#     security delete-generic-password -s "com.quasar.photon.$k.dev.com.quasar.photon.dev"
#   done   # repeat until it reports "could not be found" (one call deletes one item)
# and `defaults delete com.quasar.photon.dev`. A custom BUNDLE_ID/PHOTON_KEYCHAIN_NAMESPACE changes
# the suffix. The real bundle id (com.quasar.photon, any case) is refused outright.
set -euo pipefail
# Before the argument handling below: the logged re-run must see the original arguments (--run).
# shellcheck source=scripts/lib/log.sh
source "$(dirname "${BASH_SOURCE[0]}")/../lib/log.sh"
photon_log "$@"

# Always define PHOTON_DEV_TOOLS for this dev build path — this is what actually compiles
# Sources/QuasarClient/Models/DevTokenLogin.swift's `#if DEBUG || PHOTON_DEV_TOOLS` body into the
# binary (see Package.swift's photonDevToolsSwiftSettings, which reads this env var at manifest-
# evaluation time). `swift build -c release` does NOT auto-define DEBUG, so without this the dev-
# login path would compile to nothing here and the PHOTON_DEV_* one-liner in AGENTS.md would
# silently fall through to the normal login with no error. scripts/release/package-macos.sh (the actual
# release/notarized path) never sets this, so a shipped build never contains this code — verify
# with `nm build/macos-dev/Photon.app/Contents/MacOS/Photon | grep -c DevTokenLogin` (nonzero here)
# vs the same on a package-macos.sh output (zero).
export PHOTON_DEV_TOOLS=1

RUN_AFTER_BUILD=0
case "${1:-}" in
  --run)
    RUN_AFTER_BUILD=1
    shift
    ;;
esac

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
cd "$REPO_ROOT"

ARCH="${ARCH:-arm64}"
BUILD_DIR="${BUILD_DIR:-$REPO_ROOT/build/macos-dev}"
EXECUTABLE_NAME="Photon"
APP_NAME="Photon"
APP_BUNDLE="$BUILD_DIR/$APP_NAME.app"
BUNDLE_ID="${BUNDLE_ID:-com.quasar.photon.dev}"
if [[ "$(printf '%s' "$BUNDLE_ID" | tr '[:upper:]' '[:lower:]')" == "com.quasar.photon" ]]; then
    echo "ERROR: BUNDLE_ID=$BUNDLE_ID is the real install's identifier; a dev build would share its" >&2
    echo "       UserDefaults domain (and could migrate or delete its legacy device key). Use another id." >&2
    exit 1
fi
# Read by Keychain.swift in PHOTON_DEV_TOOLS builds; exported so a --run launch inherits it.
export PHOTON_KEYCHAIN_NAMESPACE="${PHOTON_KEYCHAIN_NAMESPACE:-$BUNDLE_ID}"
ENTITLEMENTS="$REPO_ROOT/shells/macos/Resources/QuasarClient.entitlements"
INFO_PLIST_SRC="$REPO_ROOT/shells/macos/Info.plist"
DEV_IDENTITY="${DEV_IDENTITY:-Quasar Dev}"

CARGO_VERSION="$(cargo metadata --format-version 1 --no-deps \
    | python3 -c "import sys,json; print(next(p['version'] for p in json.load(sys.stdin)['packages'] if p['name']=='quasar-client-core'))")"

# refactor/apple-shared-dedup: shells/macos/Package.swift now links shells/apple-shared's
# QuasarCore (a binary target -- an xcframework carrying a macos-arm64 slice, among others) rather
# than a separately-built dylib linked in by hand. That slice is what this rebuilds; --release
# because a dev build measuring real playback latency should not be running an unoptimized Rust
# core. The old separate `cargo build --release` + `-Xlinker -lquasar_client_core` dylib hand-off
# is gone with it: the Rust code is statically linked into Photon now, so there is no longer a
# `libquasar_client_core.dylib` for this script to build, sign, or copy into the bundle.
echo "==> Rust core (release, xcframework slices incl. macos-arm64/gstreamer-macos)"
bash "$REPO_ROOT/scripts/build/build-ios-core.sh" --release >/dev/null

# GStreamer/GLib's own shared libraries, and two Apple frameworks nothing else names -- a Rust
# staticlib carries no record of the dylibs a `cargo build`-produced dylib would have auto-linked.
# See that script's own header for why this is computed here rather than in the package manifest.
# shellcheck source=scripts/lib/macos-gstreamer-link-flags.sh
source "$REPO_ROOT/scripts/lib/macos-gstreamer-link-flags.sh"

echo "==> swift build (release, $ARCH)"
swift build -c release --arch "$ARCH" \
    --package-path "$REPO_ROOT/shells/macos" --product "$EXECUTABLE_NAME" \
    "${MACOS_GSTREAMER_LINK_ARGS[@]}" \
    -Xlinker -rpath -Xlinker @executable_path
SWIFT_BIN="$REPO_ROOT/shells/macos/.build/release/$EXECUTABLE_NAME"

echo "==> assemble .app"
rm -rf "$APP_BUNDLE"
# Staging rewrites the bundled libraries' load paths, which invalidates their signatures until the
# codesign step below re-signs them. A build that stops in between (a staging or SBOM error, ^C)
# would leave a Photon.app that looks complete but is killed by the kernel on launch
# ("Code Signature Invalid"). So the bundle only survives this script once it has been signed and
# verified; any earlier exit removes it.
BUNDLE_VERIFIED=0
remove_unfinished_bundle() {
    if [[ "$BUNDLE_VERIFIED" != 1 && -d "$APP_BUNDLE" ]]; then
        echo "==> build did not finish; removing the unsigned $APP_BUNDLE so it cannot be launched" >&2
        rm -rf "$APP_BUNDLE"
    fi
}
trap remove_unfinished_bundle EXIT
mkdir -p "$APP_BUNDLE/Contents/MacOS" "$APP_BUNDLE/Contents/Resources"
cp "$SWIFT_BIN" "$APP_BUNDLE/Contents/MacOS/$EXECUTABLE_NAME"
cp "$INFO_PLIST_SRC" "$APP_BUNDLE/Contents/Info.plist"
# Brand fonts (ATSApplicationFontsPath=Fonts in Info.plist registers them at launch).
cp -R "$REPO_ROOT/shells/macos/Resources/Fonts" "$APP_BUNDLE/Contents/Resources/Fonts"
# App icon (CFBundleIconFile=Photon in Info.plist).
cp "$REPO_ROOT/assets/branding/photon-icon/Photon.icns" "$APP_BUNDLE/Contents/Resources/Photon.icns"
mkdir -p "$APP_BUNDLE/Contents/Resources/ThirdPartyLicenses"
cp "$REPO_ROOT/docs/licenses/gstreamer-macos.md" \
    "$APP_BUNDLE/Contents/Resources/ThirdPartyLicenses/GStreamer-macOS.md"
# Dev builds get the patched applemedia plugin by default: without it HEVC arrives 267 ms late
# (accreleus/photon#116), which makes every latency observation on a dev build a measurement of a
# decoder bug rather than of Photon. Release packaging deliberately does NOT do this —
# package-macos.sh stages the stock bottle, because shipping a modified LGPL binary is a decision
# with obligations attached (docs/licenses/gstreamer-macos.md), not a default.
#
# Set PHOTON_PATCHED_APPLEMEDIA=0 to build against the stock plugin, e.g. to reproduce a report
# from a released build. Otherwise the patched plugin is (re)built here when it is missing or was
# built for a different GStreamer than Homebrew now has; the stager only uses it beside the version
# it was built for. If that build fails (no meson/ninja, a patch that no longer applies), fall back
# to the stock plugin rather than fail: a missing optimisation should not stop someone running the app.
PATCHED_DIR="$REPO_ROOT/third_party/build/applemedia"
if [[ "${PHOTON_PATCHED_APPLEMEDIA:-1}" == "1" ]]; then
    installed_gst="$(PKG_CONFIG_PATH="$(brew --prefix gstreamer)/lib/pkgconfig" pkg-config --modversion gstreamer-1.0 2>/dev/null || echo unknown)"
    patched_for="$(cat "$PATCHED_DIR/gstreamer-version" 2>/dev/null || echo "")"
    if [[ ! -f "$PATCHED_DIR/libgstapplemedia.dylib" ]]; then
        patched_for=""
    elif [[ -z "$patched_for" ]]; then
        patched_for="1.28.6" # built before the version stamp existed, which means for the pin
    fi
    if [[ "$patched_for" != "$installed_gst" ]]; then
        echo "==> patched applemedia plugin ${patched_for:+for $patched_for }missing or stale for GStreamer $installed_gst; building it"
        if ! bash "$REPO_ROOT/scripts/build/build-gstreamer-patched-macos.sh"; then
            echo "==> WARNING: could not build the patched applemedia plugin; staging the stock one"
            echo "    (HEVC will decode ~267 ms late and AV1 is not offered). See the output above."
        fi
    fi
    if [[ -f "$PATCHED_DIR/libgstapplemedia.dylib" ]]; then
        export PHOTON_PATCHED_APPLEMEDIA=1
    else
        export PHOTON_PATCHED_APPLEMEDIA=0
    fi
fi
bash "$REPO_ROOT/scripts/build/stage-gstreamer-macos.sh" "$APP_BUNDLE"
/usr/libexec/PlistBuddy -c "Set :CFBundleShortVersionString $CARGO_VERSION" "$APP_BUNDLE/Contents/Info.plist"
/usr/libexec/PlistBuddy -c "Set :CFBundleVersion $CARGO_VERSION" "$APP_BUNDLE/Contents/Info.plist"
/usr/libexec/PlistBuddy -c "Set :CFBundleIdentifier $BUNDLE_ID" "$APP_BUNDLE/Contents/Info.plist"
# Read by KeychainNamespace (PHOTON_DEV_TOOLS builds); survives `open`, which drops our environment.
/usr/libexec/PlistBuddy -c "Add :PhotonKeychainNamespace string $PHOTON_KEYCHAIN_NAMESPACE" "$APP_BUNDLE/Contents/Info.plist"
# Pick the stable identity if present, else ad-hoc (with a warning).
if security find-certificate -c "$DEV_IDENTITY" >/dev/null 2>&1; then
    SIGN_ID="$DEV_IDENTITY"
    echo "==> codesign with stable identity: $SIGN_ID"
else
    SIGN_ID="-"
    echo "==> WARNING: '$DEV_IDENTITY' identity not found — signing ad-hoc."
    echo "    Saved Keychain access will not survive rebuilds; see docs/keychain-development.md."
fi
while IFS= read -r nested_code; do
    codesign --sign "$SIGN_ID" --force "$nested_code"
done < <(find \
    "$APP_BUNDLE/Contents/Frameworks" \
    "$APP_BUNDLE/Contents/PlugIns" \
    "$APP_BUNDLE/Contents/Helpers" \
    -type f | sort)
codesign --sign "$SIGN_ID" --force --entitlements "$ENTITLEMENTS" "$APP_BUNDLE"
codesign --verify --deep --strict "$APP_BUNDLE"
BUNDLE_VERIFIED=1

echo "==> done: $APP_BUNDLE"
codesign -d --requirements - "$APP_BUNDLE" 2>&1 | grep -E "designated" || true

if [ "$RUN_AFTER_BUILD" -eq 1 ]; then
    echo "==> exec $APP_BUNDLE/Contents/MacOS/$EXECUTABLE_NAME (inherits this shell's environment)"
    exec "$APP_BUNDLE/Contents/MacOS/$EXECUTABLE_NAME"
fi
