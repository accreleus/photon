#!/usr/bin/env bash
# scripts/dev/hud-preview.sh — builds and launches the `HudPreview` harness: a standalone window that
# mounts the REAL `SessionShelf` HUD over a fake dark stage, with mock library/telemetry data, and
# no server/session/rig of any kind. Tooling only, for visual verification of HUD changes by
# whoever CAN see this machine's screen (see shells/macos/Sources/HudPreview/main.swift and
# Package.swift's HudPreview target comment for the how and why).
#
# NOT scripts/dev/dev-app.sh: no GStreamer plugin staging (this window renders no video, decodes
# nothing), no PHOTON_DEV_* rig login, no stable dev-signing story beyond ad-hoc (there is no
# Keychain item or firewall prompt at stake here worth avoiding re-prompts for).
#
# Flags (each maps straight to a SessionShelf/AppState/LibraryView preview hook — see main.swift):
#   --scene hud|library     which real view to mount (default: hud): `hud` is SessionShelf over a
#                           fake stage; `library` is the REAL LibraryView with a mock catalogue,
#                           for verifying sectioning/detail-band changes instead of HUD ones.
#   --state rest|open       initial pill/shelf expansion (default: rest; --scene hud only)
#   --tab games|input|performance   initial selected tab (default: performance; --scene hud only)
#   --dock bottom|top|leading|trailing   which edge the shelf docks to (default: bottom; --scene
#                           hud only)
#   --size WxHeight         window size in points (default: 1600x900)
#   --capture on|off        MediaSessionController.captured, for the shelf's captured-state look
#                           (--scene hud only)
#   --open-app NAME         preselects the tile named NAME so its detail band renders in the
#                           snapshot with nobody able to click it open (--scene library only)
#   --fullscreen on|off     drives SessionShelf's isFullScreen AND puts the preview window itself
#                           into real macOS fullscreen (default: off) — the repro rig for the
#                           reported black triangular wedge that only shows up in fullscreen
#   --snapshot PATH         render the composed view to a PNG at PATH and exit (no screen needed:
#                           the view draws itself into a bitmap in-process, so this works while
#                           the screen is locked and without a Screen Recording grant; still fires
#                           and exits even with --fullscreen on)
#
# HUD_PREVIEW_LAUNCH_PROOF=1: after launch, sleeps, verifies the process is still alive, greps its
# log for the WindowServer-sourced "HUD_PREVIEW_WINDOW" line main.swift prints, then sends SIGTERM
# and verifies a clean (0) exit. This is the launch-proof step described in the harness's brief —
# run it with that env var set to actually exercise it; plain `scripts/dev/hud-preview.sh` just builds
# and launches the window and leaves it running.
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
# shellcheck source=scripts/lib/log.sh
source "$REPO_ROOT/scripts/lib/log.sh"
photon_log "$@"
cd "$REPO_ROOT"

# See shells/macos/Package.swift: HUD_PREVIEW_ENABLE_TESTING gates `-enable-testing` on the
# `Photon` target, which is what makes `@testable import Photon` in HudPreview's sources resolve
# at all. PHOTON_DEV_TOOLS gates the preview-only hooks themselves (AppState.
# overrideStateForPreview, MediaSessionController.setCapturedForPreview, SessionShelf's
# preview-init overload) — same flag scripts/dev/dev-app.sh already sets for its own dev-only code.
export HUD_PREVIEW_ENABLE_TESTING=1
export PHOTON_DEV_TOOLS=1

ARCH="${ARCH:-arm64}"
BUILD_DIR="${BUILD_DIR:-$REPO_ROOT/build/hud-preview}"
EXECUTABLE_NAME="HudPreview"
APP_NAME="HudPreview"
APP_BUNDLE="$BUILD_DIR/$APP_NAME.app"
BUNDLE_ID="com.quasar.photon.hud-preview"
DEV_IDENTITY="${DEV_IDENTITY:-Quasar Dev}"

# The Rust core (xcframework) is a build product `shells/apple-shared/Package.swift`'s
# `QuasarCoreFFI` binary target expects on disk -- `Photon` (and therefore HudPreview, which links
# it) will not resolve without it. Reused from scripts/dev/dev-app.sh: --release, same as any other
# local build of this shell.
echo "==> Rust core (release, xcframework slices incl. macos-arm64/gstreamer-macos)"
bash "$REPO_ROOT/scripts/build/build-ios-core.sh" --release >/dev/null

# Needed at LINK time even though this target never starts a media pipeline: `Photon` always links
# against the gstreamer-macos-feature core, so the same flags scripts/dev/dev-app.sh computes apply
# here too. See that script for why this is computed fresh each run rather than hardcoded.
# shellcheck source=scripts/lib/macos-gstreamer-link-flags.sh
source "$REPO_ROOT/scripts/lib/macos-gstreamer-link-flags.sh"

echo "==> swift build (release, $ARCH)"
swift build -c release --arch "$ARCH" \
    --package-path "$REPO_ROOT/shells/macos" --product "$EXECUTABLE_NAME" \
    "${MACOS_GSTREAMER_LINK_ARGS[@]}" \
    -Xswiftc -enable-testing \
    -Xlinker -rpath -Xlinker @executable_path
SWIFT_BIN="$REPO_ROOT/shells/macos/.build/release/$EXECUTABLE_NAME"

echo "==> assemble .app"
rm -rf "$APP_BUNDLE"
mkdir -p "$APP_BUNDLE/Contents/MacOS" "$APP_BUNDLE/Contents/Resources"
cp "$SWIFT_BIN" "$APP_BUNDLE/Contents/MacOS/$EXECUTABLE_NAME"

cat > "$APP_BUNDLE/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleExecutable</key>
    <string>$EXECUTABLE_NAME</string>
    <key>CFBundleIdentifier</key>
    <string>$BUNDLE_ID</string>
    <key>CFBundleName</key>
    <string>$APP_NAME</string>
    <key>CFBundlePackageType</key>
    <string>APPL</string>
    <key>CFBundleShortVersionString</key>
    <string>0.0.0-preview</string>
    <key>CFBundleVersion</key>
    <string>1</string>
    <key>LSMinimumSystemVersion</key>
    <string>13.0</string>
    <key>LSUIElement</key>
    <false/>
    <key>NSHighResolutionCapable</key>
    <true/>
    <key>ATSApplicationFontsPath</key>
    <string>Fonts</string>
</dict>
</plist>
PLIST

# Brand fonts, so the HUD's actual typography (QuasarTheme's `Font.quasar*`) renders instead of a
# system-font fallback -- the whole point of this harness is a faithful look, not a rough one.
cp -R "$REPO_ROOT/shells/macos/Resources/Fonts" "$APP_BUNDLE/Contents/Resources/Fonts"

# Pick the stable dev identity if present, else ad-hoc. No entitlements file: this process opens
# no Keychain item, makes no network call, and captures no real input device, so there is nothing
# here an entitlement would be gating.
if security find-certificate -c "$DEV_IDENTITY" >/dev/null 2>&1; then
    SIGN_ID="$DEV_IDENTITY"
    echo "==> codesign with stable identity: $SIGN_ID"
else
    SIGN_ID="-"
    echo "==> '$DEV_IDENTITY' identity not found — signing ad-hoc."
fi
codesign --sign "$SIGN_ID" --force "$APP_BUNDLE"
codesign --verify --strict "$APP_BUNDLE"

echo "==> done: $APP_BUNDLE"

BIN_PATH="$APP_BUNDLE/Contents/MacOS/$EXECUTABLE_NAME"

if [[ "${HUD_PREVIEW_LAUNCH_PROOF:-0}" != "1" ]]; then
    echo "==> launching: $BIN_PATH $*"
    exec "$BIN_PATH" "$@"
fi

echo "==> launch-proof run: $BIN_PATH $*"
LOG_FILE="$(mktemp -t hud-preview-launch-proof)"
"$BIN_PATH" "$@" >"$LOG_FILE" 2>&1 &
PID=$!

sleep 5
if ! kill -0 "$PID" 2>/dev/null; then
    echo "FAIL: process $PID exited within 5s" >&2
    cat "$LOG_FILE" >&2
    rm -f "$LOG_FILE"
    exit 1
fi
echo "OK: process $PID alive after 5s"

if ! grep -q "HUD_PREVIEW_WINDOW " "$LOG_FILE"; then
    echo "FAIL: no HUD_PREVIEW_WINDOW line in log (WindowServer never reported an on-screen window)" >&2
    cat "$LOG_FILE" >&2
    kill "$PID" 2>/dev/null || true
    rm -f "$LOG_FILE"
    exit 1
fi
echo "==> window proof:"
grep "HUD_PREVIEW_WINDOW " "$LOG_FILE"

kill -TERM "$PID"
if wait "$PID"; then
    echo "OK: exited cleanly (0) after SIGTERM"
else
    STATUS=$?
    echo "FAIL: exit status $STATUS after SIGTERM (expected 0)" >&2
    cat "$LOG_FILE" >&2
    rm -f "$LOG_FILE"
    exit 1
fi

rm -f "$LOG_FILE"
