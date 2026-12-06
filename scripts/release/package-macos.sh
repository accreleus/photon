#!/usr/bin/env bash
# NOTE (2026-12-06): this script builds the SwiftUI shell and the UniFFI xcframework, both deleted
# (last commit with them: c882d603), so it no longer runs. It is kept for its sign, notarize, staple
# and .dmg steps, which have to move onto `scripts/build/photon-macos-app.sh --release`.
# scripts/release/package-macos.sh — local macOS release packaging: build → sign → notarize →
# staple → .dmg. Also a standalone `--verify` mode for re-checking an already-built .app/.dmg
# (NCR-18/#70).
#
#   scripts/release/package-macos.sh                    build + sign + notarize + staple + .dmg
#   scripts/release/package-macos.sh --verify <path>     verify-only: codesign, Gatekeeper, media probe
#
# PREREQUISITES
# ─────────────
#   • macOS with Xcode Command Line Tools (codesign, xcrun, hdiutil, plutil, PlistBuddy)
#   • xcodebuild (full Xcode) for the .app bundle step (see STEP 2 below)
#   • A Developer ID Application certificate loaded in a macOS keychain
#   • Notarization credentials stored in a notarytool keychain profile (recommended) or
#     supplied via APPLE_ID / APPLE_TEAM_ID / APPLE_APP_PW environment variables.
#
# REQUIRED ENVIRONMENT VARIABLES (build mode only — `--verify` needs none of these)
# ───────────────────────────────
#   PHOTON_SIGN_IDENTITY   Developer ID Application identity string, e.g.:
#                            "Developer ID Application: Acme Corp (ABCDE12345)"
#                          This must be the full string from `security find-identity -v`.
#                          `DEVELOPER_ID` is accepted as a back-compat alias.
#
#   One of the following two notarization methods:
#
#   Method A — keychain profile (recommended; avoids passing credentials as env vars):
#     PHOTON_NOTARY_PROFILE   Name of the `xcrun notarytool store-credentials` profile, e.g.
#                               "quasar-notary" — passed to
#                               `xcrun notarytool submit --keychain-profile`. `NOTARY_PROFILE`
#                               is accepted as a back-compat alias. Create with:
#                                 xcrun notarytool store-credentials "quasar-notary" \
#                                   --apple-id you@example.com \
#                                   --team-id ABCDE12345 \
#                                   --password "@keychain:AC_PASSWORD"
#     NOTARY_KEYCHAIN   (optional) path to the keychain holding the profile. Set this in
#                       CI when the profile lives in a temporary keychain; omit locally
#                       (notarytool then resolves the profile from the default keychain).
#
#   Method B — direct credentials (used in CI where a keychain profile cannot persist):
#     APPLE_ID          Apple ID / App Store Connect account e-mail.
#     APPLE_TEAM_ID     10-character Team ID from developer.apple.com.
#     APPLE_APP_PW      App-specific password generated at appleid.apple.com.
#
# OPTIONAL ENVIRONMENT VARIABLES
# ───────────────────────────────
#   BUILD_DIR     Where to stage the .app and .dmg (default: build/macos).
#   BUNDLE_ID     Override CFBundleIdentifier (default: com.quasar.photon).
#   VOLUME_NAME   DMG volume title (default: "Photon").
#   ARCH          Target architecture. Only arm64 is currently supported (default: arm64).
#
#   PHOTON_PATCHED_APPLEMEDIA   0 or 1 (default: 0 for THIS script). Whether to stage Photon's
#                          patched `libgstapplemedia.dylib` (fixes the HEVC ~267 ms decode
#                          latency and the AV1 crash — docs/evidence/hevc-vtdec-patch-2026-09-03.md,
#                          docs/evidence/av1-vtdec-patch-2026-09-03.md) instead of the stock
#                          Homebrew build. `scripts/dev/dev-app.sh` defaults this to 1 for local
#                          verification; this script defaults it to 0 because a signed,
#                          notarized, publicly redistributed release is a different bar: the
#                          patch has not been submitted upstream yet (docs/upstream/
#                          gst-plugins-bad-vtdec-hevc-dpb.md — "prepared, not submitted"), and
#                          shipping a modified system library to the public, ahead of upstream
#                          review, is a maintainer call this repo does not make unilaterally
#                          (issue #116's latest comment: "decide whether signed releases ship
#                          the patched plugin"). Set PHOTON_PATCHED_APPLEMEDIA=1 explicitly to
#                          override once that decision is made; the choice is echoed in STEP 3's
#                          output either way, and recorded in the SBOM
#                          (scripts/release/generate-gstreamer-sbom.sh already keys off this same var).

set -euo pipefail
# Dev-only switches must never reach a release (ACC-135, ACC-71): they compile Keychain namespacing,
# the dev-login path and the preview fixture hooks into both shells/macos and shells/apple-shared at
# manifest-evaluation time, which a shipped build must not carry. Refuse rather than silently strip
# a variable someone exported on purpose.
for dev_var in PHOTON_DEV_TOOLS PHOTON_KEYCHAIN_NAMESPACE; do
  if [[ -n "${!dev_var:-}" ]]; then
    echo "ERROR: $dev_var is set; unset it. It is a dev-build switch and must not be set for a release." >&2
    exit 1
  fi
done
# A release is strict everywhere: the stager and the SBOM generator both refuse any runtime that
# differs from the pinned manifest when this is set, and only relax it for dev builds.
export PHOTON_RELEASE_STAGING=1

# -- Verification helpers (shared by --verify mode and, in future, a post-build self-check) --
# A Mach-O binary loading anything outside @executable_path/@loader_path/@rpath or the system
# is exactly the class of bug stage-gstreamer-macos.sh's staging-time checks exist to prevent
# (an absolute Homebrew path baked into a shipped binary); this re-runs the same shape of check
# against an already-produced bundle, independent of whether that bundle was built on this
# machine or handed over as a .app/.dmg to verify.
# shellcheck source=scripts/lib/macos-media-probe.sh
source "$(dirname "${BASH_SOURCE[0]}")/../lib/macos-media-probe.sh"

photon_verify_app() {
    local app="$1"
    echo "--> codesign --verify --deep --strict"
    codesign --verify --deep --strict --verbose=2 "$app"
    echo "--> spctl --assess (Gatekeeper, execute context)"
    spctl -a -vv --type execute "$app"
    echo "--> xcrun stapler validate"
    if ! xcrun stapler validate "$app"; then
        echo "    NOTE: not stapled (expected for a build that was never submitted for notarization)"
    fi
    echo "--> media runtime probe (no external/Homebrew load paths)"
    photon_media_runtime_probe "$app"
}

if [[ "${1:-}" == "--verify" ]]; then
    shift
    VERIFY_TARGET="${1:?ERROR: --verify requires a path to a built .app or .dmg}"
    [[ -e "$VERIFY_TARGET" ]] || { echo "ERROR: $VERIFY_TARGET does not exist" >&2; exit 1; }
    echo "==> VERIFY MODE: $VERIFY_TARGET"
    case "$VERIFY_TARGET" in
        *.dmg)
            echo "--> spctl --assess (dmg, Gatekeeper primary-signature context)"
            spctl -a -t open --context context:primary-signature -vv "$VERIFY_TARGET"
            MOUNT_DIR="$(mktemp -d)"
            echo "--> mounting $VERIFY_TARGET at $MOUNT_DIR to verify the .app inside"
            hdiutil attach "$VERIFY_TARGET" -mountpoint "$MOUNT_DIR" -nobrowse -quiet
            trap 'hdiutil detach "$MOUNT_DIR" -quiet || true' EXIT
            APP_IN_DMG="$(find "$MOUNT_DIR" -maxdepth 1 -name '*.app' | head -1)"
            [[ -n "$APP_IN_DMG" ]] || { echo "ERROR: no .app found inside $VERIFY_TARGET" >&2; exit 1; }
            photon_verify_app "$APP_IN_DMG"
            ;;
        *.app)
            photon_verify_app "$VERIFY_TARGET"
            ;;
        *)
            echo "ERROR: --verify target must be a .app or .dmg (got $VERIFY_TARGET)" >&2
            exit 1
            ;;
    esac
    echo ""
    echo "==> VERIFY: all checks passed for $VERIFY_TARGET"
    exit 0
fi

# Public redistribution is fail-closed. The development bundle may be built locally, but this
# signed/notarized release path requires an external approval record from the project's legal
# review. The record is deliberately not generated by this script.
: "${PHOTON_GSTREAMER_COMPLIANCE_APPROVAL:?ERROR: path to approved GStreamer compliance record is required}"
bash "$(dirname "${BASH_SOURCE[0]}")/validate-gstreamer-compliance.sh" \
    "$PHOTON_GSTREAMER_COMPLIANCE_APPROVAL"

# ── 0. Resolve repository root ──────────────────────────────────────────────────────────
REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
cd "$REPO_ROOT"

# ── 1. Validate required environment variables ───────────────────────────────────────────
# PHOTON_SIGN_IDENTITY / PHOTON_NOTARY_PROFILE are the current names; DEVELOPER_ID /
# NOTARY_PROFILE (this script's original names) still work so existing keychain-profile setups
# and CI secrets do not need to be renamed at the same time as this script.
DEVELOPER_ID="${PHOTON_SIGN_IDENTITY:-${DEVELOPER_ID:-}}"
NOTARY_PROFILE="${PHOTON_NOTARY_PROFILE:-${NOTARY_PROFILE:-}}"

: "${DEVELOPER_ID:?ERROR: PHOTON_SIGN_IDENTITY (or DEVELOPER_ID) env var is required (Developer ID Application: ...)}"

# Determine notarization method.
if [[ -n "$NOTARY_PROFILE" ]]; then
    NOTARY_METHOD="profile"
elif [[ -n "${APPLE_ID:-}" && -n "${APPLE_TEAM_ID:-}" && -n "${APPLE_APP_PW:-}" ]]; then
    NOTARY_METHOD="direct"
else
    echo "ERROR: notarization credentials missing." >&2
    echo "       Set PHOTON_NOTARY_PROFILE (keychain profile method), or set" >&2
    echo "       APPLE_ID + APPLE_TEAM_ID + APPLE_APP_PW (direct method)." >&2
    exit 1
fi

# ── 2. Resolve version from Cargo metadata ────────────────────────────────────────────────
# The single source of truth is core/Cargo.toml (workspace package version).
# CFBundleShortVersionString == CARGO_PKG_VERSION == CLIENT_BUILD_VERSION. The wire's CLIENT_VERSION
# (P9-08) is its MAJOR.MINOR.PATCH, so a pre-release bundle presents its release core.
CARGO_VERSION="$(cargo metadata --format-version 1 --no-deps \
    | python3 -c "
import sys, json
pkgs = json.load(sys.stdin)['packages']
v = next(p['version'] for p in pkgs if p['name'] == 'quasar-client-core')
print(v)
")"
echo "==> Version from Cargo: $CARGO_VERSION"

# ── 3. Configuration ─────────────────────────────────────────────────────────────────────
ARCH="${ARCH:-arm64}"
if [[ "$ARCH" != "arm64" ]]; then
    echo "ERROR: Photon currently releases for Apple Silicon only (ARCH=arm64)" >&2
    exit 1
fi
if [[ "$(uname -m)" != "arm64" ]]; then
    echo "ERROR: release packaging must run natively on Apple Silicon" >&2
    exit 1
fi
bash "$REPO_ROOT/scripts/release/verify-gstreamer-release-toolchain.sh"
BUILD_DIR="${BUILD_DIR:-$REPO_ROOT/build/macos}"
BUNDLE_ID="${BUNDLE_ID:-com.quasar.photon}"
VOLUME_NAME="${VOLUME_NAME:-Photon}"
APP_NAME="Photon"
APP_BUNDLE="$BUILD_DIR/$APP_NAME.app"
DMG_PATH="$BUILD_DIR/${APP_NAME}-${CARGO_VERSION}-${ARCH}.dmg"
ENTITLEMENTS="$REPO_ROOT/shells/macos/Resources/QuasarClient.entitlements"
INFO_PLIST_SRC="$REPO_ROOT/shells/macos/Info.plist"

mkdir -p "$BUILD_DIR"

echo "==> Build dir:   $BUILD_DIR"
echo "==> App bundle:  $APP_BUNDLE"
echo "==> DMG:         $DMG_PATH"
echo "==> Identity:    $DEVELOPER_ID"
echo "==> Bundle ID:   $BUNDLE_ID"
echo "==> Arch:        $ARCH"
echo "==> Patched applemedia: ${PHOTON_PATCHED_APPLEMEDIA:-0} (default 0 -- see PHOTON_PATCHED_APPLEMEDIA in the header comment; issue #116 tracks the maintainer decision to ship it)"

# ── STEP 1: Build the Rust core + Swift bindings (release) ───────────────────────────────
# refactor/apple-shared-dedup: shells/macos/Package.swift links shells/apple-shared's QuasarCore
# (a binary target -- an xcframework with a macos-arm64/gstreamer-macos slice, among others) and
# QuasarPlayerKit, rather than a separately-built dylib hand-linked in with -Xlinker flags. This
# one script call rebuilds that xcframework slice (release profile) and regenerates the tracked
# Swift bindings both shells share -- see shells/apple-shared/README.md "De-duplication".
echo ""
echo "==> STEP 1: Rust core + Swift bindings (xcframework slices incl. macos-arm64/gstreamer-macos)"
bash "$REPO_ROOT/scripts/build/build-ios-core.sh" --release

# ── STEP 3: Build the .app bundle with xcodebuild ─────────────────────────────────────────
# NOTE: xcodebuild requires full Xcode (not just Command Line Tools).
# The SwiftPM Package.swift in shells/macos/ does not produce a signed .app bundle
# directly — it produces an executable.  We use xcodebuild to build the .app (which
# honours the Info.plist and produces the correct bundle layout), then codesign separately
# with the entitlements file.
#
# If you are using a Swift Package Manager-only toolchain (no Xcode project / .xcodeproj),
# replace this step with:
#   swift build -c release --arch "$ARCH" \
#     --package-path "$REPO_ROOT/shells/macos" \
#     --product Photon
#   # then assemble the .app bundle manually (see assembling steps below).
#
# For the canonical Xcode project path:
echo ""
echo "==> STEP 3: build .app via xcodebuild"

# Apple Silicon is the only supported release target for the current reference client.
XCODE_ARCH="arm64"

# OPTION A: xcodebuild (requires .xcodeproj — create one from the Package.swift or use
#           Xcode > File > Convert > Package).
#
# xcodebuild \
#     -scheme QuasarClient \
#     -configuration Release \
#     -sdk "$XCODE_SDK" \
#     -arch "$XCODE_ARCH" \
#     SYMROOT="$BUILD_DIR/xcode-build" \
#     CODE_SIGN_IDENTITY="" \
#     CODE_SIGNING_REQUIRED=NO \
#     CODE_SIGNING_ALLOWED=NO
# APP_BUNDLE="$(find "$BUILD_DIR/xcode-build" -name '*.app' | head -1)"

# OPTION B: swift build + manual .app assembly (no Xcode project required).
# GStreamer/GLib's own shared libraries, and two Apple frameworks nothing else names -- a Rust
# staticlib carries no record of the dylibs a `cargo build`-produced dylib would have auto-linked.
# See that script's own header for why this is computed here rather than in the package manifest.
# shellcheck source=scripts/lib/macos-gstreamer-link-flags.sh
source "$REPO_ROOT/scripts/lib/macos-gstreamer-link-flags.sh"

echo "    swift build (Release, $ARCH)"
swift build \
    -c release \
    --arch "$XCODE_ARCH" \
    --package-path "$REPO_ROOT/shells/macos" \
    --product Photon \
    "${MACOS_GSTREAMER_LINK_ARGS[@]}" \
    -Xlinker -rpath -Xlinker @executable_path \
    2>&1 | sed 's/^/    /'

SWIFT_BIN="$REPO_ROOT/shells/macos/.build/release/Photon"
if [[ ! -f "$SWIFT_BIN" ]]; then
    echo "ERROR: swift build did not produce $SWIFT_BIN" >&2
    exit 1
fi

echo "    assembling .app bundle at $APP_BUNDLE"
rm -rf "$APP_BUNDLE"
mkdir -p "$APP_BUNDLE/Contents/MacOS"
mkdir -p "$APP_BUNDLE/Contents/Resources"

# Copy the compiled executable. The Rust core is statically linked into it now
# (refactor/apple-shared-dedup) -- no separate libquasar_client_core.dylib to stage alongside it.
cp "$SWIFT_BIN" "$APP_BUNDLE/Contents/MacOS/$APP_NAME"

# Brand fonts (ATSApplicationFontsPath=Fonts in Info.plist registers them at launch).
cp -R "$REPO_ROOT/shells/macos/Resources/Fonts" "$APP_BUNDLE/Contents/Resources/Fonts"
# App icon (CFBundleIconFile=Photon in Info.plist).
cp "$REPO_ROOT/assets/branding/photon-icon/Photon.icns" "$APP_BUNDLE/Contents/Resources/Photon.icns"
mkdir -p "$APP_BUNDLE/Contents/Resources/ThirdPartyLicenses"
cp "$REPO_ROOT/docs/licenses/gstreamer-macos.md" \
    "$APP_BUNDLE/Contents/Resources/ThirdPartyLicenses/GStreamer-macOS.md"

# Stamp and copy Info.plist with the correct version.
cp "$INFO_PLIST_SRC" "$APP_BUNDLE/Contents/Info.plist"
/usr/libexec/PlistBuddy -c "Set :CFBundleShortVersionString $CARGO_VERSION" \
    "$APP_BUNDLE/Contents/Info.plist"
/usr/libexec/PlistBuddy -c "Set :CFBundleIdentifier $BUNDLE_ID" \
    "$APP_BUNDLE/Contents/Info.plist"
# CFBundleVersion: use BUILD_NUM if set in CI, otherwise the Cargo version.
BUNDLE_BUILD="${BUILD_NUM:-$CARGO_VERSION}"
/usr/libexec/PlistBuddy -c "Set :CFBundleVersion $BUNDLE_BUILD" \
    "$APP_BUNDLE/Contents/Info.plist"

echo "    CFBundleShortVersionString = $CARGO_VERSION"
echo "    CFBundleVersion            = $BUNDLE_BUILD"

echo "    staging self-contained GStreamer runtime"
# PHOTON_RELEASE_STAGING=1 (exported above): a release stages exactly the pinned GStreamer; only
# dev builds accept a newer installed version.
bash "$REPO_ROOT/scripts/build/stage-gstreamer-macos.sh" "$APP_BUNDLE"

# ── STEP 4: Codesign (hardened runtime + entitlements) ────────────────────────────────────
# Sign inner code first, then the .app bundle (inside-out order is required by codesign).
#
# refactor/apple-shared-dedup (#144) statically links quasar-client-core into the executable via
# the apple-shared xcframework -- there is no more standalone libquasar_client_core.dylib in the
# bundle to sign separately. What DOES still need signing here is everything
# stage-gstreamer-macos.sh staged: the GStreamer/libnice runtime under Frameworks/, the plugin
# set under PlugIns/gstreamer (stock or, when PHOTON_PATCHED_APPLEMEDIA=1, Photon's patched
# libgstapplemedia.dylib in that same set -- it is just another file this loop finds), and the
# plugin scanner under Helpers/.
echo ""
echo "==> STEP 4: codesign (hardened runtime, entitlements)"
echo "    entitlements: $ENTITLEMENTS"

while IFS= read -r nested_code; do
    codesign \
        --sign "$DEVELOPER_ID" \
        --options runtime \
        --timestamp \
        --force \
        "$nested_code"
    echo "    signed: ${nested_code#"$APP_BUNDLE/Contents/"}"
done < <(find \
    "$APP_BUNDLE/Contents/Frameworks" \
    "$APP_BUNDLE/Contents/PlugIns" \
    "$APP_BUNDLE/Contents/Helpers" \
    -type f | sort)

# Sign the .app bundle (--deep signs nested code, but we signed the staged GStreamer runtime
# explicitly first to ensure correct entitlement propagation — --deep does NOT apply
# entitlements to nested items, only to the top-level bundle).
codesign \
    --sign "$DEVELOPER_ID" \
    --options runtime \
    --timestamp \
    --force \
    --entitlements "$ENTITLEMENTS" \
    --deep \
    "$APP_BUNDLE"
echo "    signed: $APP_BUNDLE"

# Verify the signature before submitting for notarization.
codesign --verify --deep --strict --verbose=2 "$APP_BUNDLE"
echo "    codesign verify: OK"

# ── STEP 5: Create a zip archive for notarytool submission ────────────────────────────────
# notarytool accepts .zip, .pkg, or .dmg.  We notarize the .app as a zip first (faster
# turnaround than a .dmg); the staple target is the .app inside the final .dmg.
NOTARY_ZIP="$BUILD_DIR/${APP_NAME}-${CARGO_VERSION}-${ARCH}-notarize.zip"
echo ""
echo "==> STEP 5: creating zip for notarytool ($NOTARY_ZIP)"
ditto -c -k --keepParent "$APP_BUNDLE" "$NOTARY_ZIP"

# ── STEP 6: Submit for notarization and wait ─────────────────────────────────────────────
echo ""
echo "==> STEP 6: notarytool submit --wait"
if [[ "$NOTARY_METHOD" == "profile" ]]; then
    # notarytool resolves --keychain-profile from the DEFAULT keychain unless told
    # otherwise. CI stores the profile in a temporary keychain, so it must pass
    # NOTARY_KEYCHAIN to point notarytool at it; locally it's unset (default keychain).
    NOTARY_KEYCHAIN_ARGS=()
    if [[ -n "${NOTARY_KEYCHAIN:-}" ]]; then
        NOTARY_KEYCHAIN_ARGS=(--keychain "$NOTARY_KEYCHAIN")
    fi
    xcrun notarytool submit "$NOTARY_ZIP" \
        --keychain-profile "$NOTARY_PROFILE" \
        "${NOTARY_KEYCHAIN_ARGS[@]}" \
        --wait 2>&1 | sed 's/^/    /'
else
    xcrun notarytool submit "$NOTARY_ZIP" \
        --apple-id "$APPLE_ID" \
        --team-id "$APPLE_TEAM_ID" \
        --password "$APPLE_APP_PW" \
        --wait 2>&1 | sed 's/^/    /'
fi

# ── STEP 7: Staple the notarization ticket to the .app ────────────────────────────────────
echo ""
echo "==> STEP 7: xcrun stapler staple"
xcrun stapler staple "$APP_BUNDLE"
echo "    stapled: $APP_BUNDLE"

# Validate the staple.
xcrun stapler validate "$APP_BUNDLE"
echo "    stapler validate: OK"

# ── STEP 8: Create the .dmg ─────────────────────────────────────────────────────────────
echo ""
echo "==> STEP 8: hdiutil create .dmg"
# Scratch image: writeable HFS+ for populating, then convert to read-only UDIF compressed.
SCRATCH_DMG="$BUILD_DIR/${APP_NAME}-scratch.dmg"
hdiutil create \
    -volname "$VOLUME_NAME" \
    -srcfolder "$APP_BUNDLE" \
    -ov \
    -format UDZO \
    -imagekey zlib-level=9 \
    "$SCRATCH_DMG"

mv -f "$SCRATCH_DMG" "$DMG_PATH"
echo "    created: $DMG_PATH"

# ── STEP 9: Codesign the .dmg ───────────────────────────────────────────────────────────
# Signing the .dmg is optional but strongly recommended: Gatekeeper quarantines the .dmg
# itself if it is unsigned; signing it prevents a second Gatekeeper dialog on mount.
echo ""
echo "==> STEP 9: codesign the .dmg"
codesign \
    --sign "$DEVELOPER_ID" \
    --timestamp \
    --force \
    "$DMG_PATH"
echo "    signed: $DMG_PATH"

# ── Done ────────────────────────────────────────────────────────────────────────────────
rm -f "$NOTARY_ZIP"
echo ""
echo "==> Packaging complete."
echo "    DMG: $DMG_PATH"
echo ""
echo "==> OPERATOR VERIFICATION (run on a clean machine with Gatekeeper active):"
echo "    spctl -a -t open --context context:primary-signature -v \"$DMG_PATH\""
echo "    spctl -a -vvv \"$APP_BUNDLE\""
echo "    stapler validate \"$APP_BUNDLE\""
