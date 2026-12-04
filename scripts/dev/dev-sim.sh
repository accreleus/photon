#!/usr/bin/env bash
# Build the tvOS or iOS app, boot a simulator, install the app and launch it, with its output in
# your terminal and the log.
#
# Usage: scripts/dev/dev-sim.sh tvos|ios [options]
#   --device NAME   simulator to use, by name (e.g. "Apple TV 4K (3rd generation)", "iPad Air 11-inch (M3)").
#                   Default: one already booted for that platform, else the first Apple TV / iPhone.
#   --skip-core     do not rebuild the Rust core (only safe when nothing under core/ changed)
#   --release       build the app's Release configuration (default Debug)
#   --no-launch     build and install, but do not launch
#
# The app's stdout/stderr (photon-gstreamer:, photon-present: counters and so on) stream here until
# you quit the app or press Ctrl-C, and land in build/logs/dev-sim-<time>.log with the build.
#
# Dev sign-in (Debug tvOS only): export PHOTON_DEV_API, PHOTON_DEV_TOKEN and PHOTON_DEV_TLS_SHA256
# (and optionally PHOTON_DEV_APP_ID) from scripts/dev/rig-dev-login.sh output before running this;
# they are handed to the app as SIMCTL_CHILD_* variables and never printed.
#
# Core slices: `ios` rebuilds the core with --skip-tvos, which drops the tvOS slices, so the next
# `tvos` run must rebuild the core (i.e. not use --skip-core).
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
# shellcheck source=scripts/lib/log.sh
source "$REPO_ROOT/scripts/lib/log.sh"
photon_log "$@"
cd "$REPO_ROOT"

usage() {
  sed -n '5,10p' "${BASH_SOURCE[0]}" | sed 's/^# \{0,1\}//' >&2
  exit 2
}

PLATFORM="${1:-}"
[[ $# -gt 0 ]] && shift
DEVICE_NAME=""
SKIP_CORE=0
CONFIGURATION="Debug"
LAUNCH=1
while [[ $# -gt 0 ]]; do
  case "$1" in
    --device)
      [[ $# -ge 2 ]] || usage
      DEVICE_NAME="$2"
      shift
      ;;
    --skip-core) SKIP_CORE=1 ;;
    --release) CONFIGURATION="Release" ;;
    --no-launch) LAUNCH=0 ;;
    *) usage ;;
  esac
  shift
done

case "$PLATFORM" in
  tvos)
    PROJECT="shells/tvos/Photon.xcodeproj"
    SCHEME="Photon tvOS"
    BUNDLE_ID="com.quasar.photon.tvos"
    RUNTIME_PREFIX="com.apple.CoreSimulator.SimRuntime.tvOS-"
    DEFAULT_DEVICE_PREFIX="Apple TV"
    SDK_DIR="appletvsimulator"
    OS_NAME="tvOS"
    ;;
  ios)
    PROJECT="shells/ios/Photon.xcodeproj"
    SCHEME="Photon iOS"
    BUNDLE_ID="com.quasar.photon.ios"
    RUNTIME_PREFIX="com.apple.CoreSimulator.SimRuntime.iOS-"
    DEFAULT_DEVICE_PREFIX="iPhone"
    SDK_DIR="iphonesimulator"
    OS_NAME="iOS"
    ;;
  *) usage ;;
esac

# A full Xcode is required; the Command Line Tools carry no simulator SDKs.
if [[ -z "${DEVELOPER_DIR:-}" ]] && [[ "$(xcode-select -p 2>/dev/null || true)" == *CommandLineTools* ]]; then
  if [[ -d /Applications/Xcode.app/Contents/Developer ]]; then
    export DEVELOPER_DIR=/Applications/Xcode.app/Contents/Developer
    echo "==> xcode-select points at the Command Line Tools; using DEVELOPER_DIR=$DEVELOPER_DIR"
  else
    echo "ERROR: a full Xcode is required, and none was found at /Applications/Xcode.app." >&2
    echo "       Set DEVELOPER_DIR to your Xcode's Developer dir." >&2
    exit 1
  fi
fi

# 1. The Rust core.
if [[ "$SKIP_CORE" == "1" ]]; then
  echo "==> Skipping the core build (--skip-core)"
elif [[ "$PLATFORM" == "tvos" ]]; then
  bash scripts/build/build-apple-core.sh
else
  bash scripts/build/build-apple-core.sh --skip-tvos
fi

# 2. Pick a simulator: the named one, else a booted one for this platform, else the first
#    available device whose name starts with the platform's default ("Apple TV", "iPhone").
echo "==> Choosing a $PLATFORM simulator"
DEVICE_LINE="$(
  xcrun simctl list devices available -j |
    RUNTIME_PREFIX="$RUNTIME_PREFIX" DEVICE_NAME="$DEVICE_NAME" DEFAULT_PREFIX="$DEFAULT_DEVICE_PREFIX" \
      /usr/bin/python3 -c '
import json, os, sys
prefix = os.environ["RUNTIME_PREFIX"]
wanted = os.environ["DEVICE_NAME"]
default = os.environ["DEFAULT_PREFIX"]
by_runtime = json.load(sys.stdin)["devices"]
devices = []
# Newest runtime first, so the default lands on the current OS.
for runtime in sorted((r for r in by_runtime if r.startswith(prefix)), reverse=True):
    devices += by_runtime[runtime]
if wanted:
    picks = [d for d in devices if d["name"] == wanted]
else:
    picks = [d for d in devices if d["state"] == "Booted"]
    picks += [d for d in devices if d["name"].startswith(default)]
    picks += devices
if picks:
    print(picks[0]["udid"] + "\t" + picks[0]["name"])
'
)"
if [[ -z "$DEVICE_LINE" ]]; then
  if [[ -n "$DEVICE_NAME" ]]; then
    echo "ERROR: no available $PLATFORM simulator named '$DEVICE_NAME'. Available:" >&2
    xcrun simctl list devices available | awk -v os="-- $OS_NAME " 'index($0, "--") == 1 { on = index($0, os) == 1; next } on' >&2 || true
  else
    echo "ERROR: no $PLATFORM simulator is installed. Install the runtime with" >&2
    echo "       xcodebuild -downloadPlatform $OS_NAME" >&2
    echo "       (or Xcode > Settings > Components), then rerun." >&2
  fi
  exit 1
fi
UDID="${DEVICE_LINE%%$'\t'*}"
echo "    $(echo "$DEVICE_LINE" | cut -f2) ($UDID)"

# 3. Build the app for that simulator. Unsigned, as the READMEs document; the linker's ad-hoc
#    signature is enough for the simulator.
DERIVED="build/sim-$PLATFORM"
echo "==> Building '$SCHEME' ($CONFIGURATION)"
xcodebuild \
  -project "$PROJECT" \
  -scheme "$SCHEME" \
  -configuration "$CONFIGURATION" \
  -destination "id=$UDID" \
  -derivedDataPath "$DERIVED" \
  CODE_SIGNING_ALLOWED=NO \
  build
APP="$DERIVED/Build/Products/$CONFIGURATION-$SDK_DIR/Photon.app"
if [[ ! -d "$APP" ]]; then
  echo "ERROR: the build reported success but $APP is missing." >&2
  exit 1
fi

# 4. Boot it and bring up Simulator.app on it.
echo "==> Booting the simulator"
xcrun simctl boot "$UDID" 2>/dev/null || true # already booted is fine
# Simulator.app ships inside Xcode; open it by path, since newer Xcodes do not register it with
# Launch Services by name. Without a window the simulator still runs the app, so this is not fatal.
SIMULATOR_APP="${DEVELOPER_DIR:-$(xcode-select -p)}/Applications/Simulator.app"
if [[ -d "$SIMULATOR_APP" ]]; then
  open "$SIMULATOR_APP" --args -CurrentDeviceUDID "$UDID" ||
    echo "WARNING: could not open $SIMULATOR_APP; the simulator runs without a window." >&2
else
  echo "WARNING: no Simulator.app at $SIMULATOR_APP; the simulator runs without a window." >&2
fi
xcrun simctl bootstatus "$UDID" -b

# 5. Install and launch.
echo "==> Installing $APP"
xcrun simctl install "$UDID" "$APP"
if [[ "$LAUNCH" == "0" ]]; then
  echo "==> Installed; not launching (--no-launch)"
  exit 0
fi

# Hand the dev sign-in to the app without echoing it. simctl strips the SIMCTL_CHILD_ prefix.
for var in PHOTON_DEV_API PHOTON_DEV_TOKEN PHOTON_DEV_TLS_SHA256 PHOTON_DEV_APP_ID; do
  if [[ -n "${!var:-}" ]]; then
    export "SIMCTL_CHILD_$var=${!var}"
    echo "    passing $var"
  fi
done

echo "==> Launching $BUNDLE_ID; its output follows. Quit the app or press Ctrl-C to stop."
xcrun simctl launch --terminate-running-process --console-pty "$UDID" "$BUNDLE_ID"
