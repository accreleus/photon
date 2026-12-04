#!/usr/bin/env bash
# Build every Apple slice of QuasarCoreFFI.xcframework in the one order that works.
#
# scripts/build/build-ios-core.sh recreates the xcframework from scratch (iOS device, iOS simulator,
# macOS) and so drops any tvOS slice already in it; scripts/build/build-tvos-core.sh then adds one tvOS
# slice at a time, keeping the others. Keeping an old tvOS slice across a core rebuild would be
# wrong anyway: it carries the previous FFI surface, and UniFFI's checksums would reject it at
# runtime. So a core change means: iOS/macOS first, then both tvOS slices, every time.
#
# Usage: scripts/build/build-apple-core.sh [--skip-tvos] [--stock-applemedia]
#   --skip-tvos          build only the iOS and macOS slices (what build-ios-core.sh alone produces)
#   --stock-applemedia   link tvOS against the framework's stock applemedia instead of Photon's
#                        patched build (which fixes the HEVC decode hold; see
#                        build-gstreamer-patched-tvos.sh). A failed patched build also falls back.
#
# Needs a full Xcode (tvOS SDK included), the Rust targets aarch64-apple-ios, aarch64-apple-ios-sim,
# aarch64-apple-darwin, aarch64-apple-tvos and aarch64-apple-tvos-sim, and network access the first
# time, to fetch the pinned official GStreamer tvOS XCFramework into build/tvos-deps.
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
# shellcheck source=scripts/lib/log.sh
source "$ROOT/scripts/lib/log.sh"
photon_log "$@"
cd "$ROOT"

SKIP_TVOS=0
STOCK_APPLEMEDIA=0
for arg in "$@"; do
  case "$arg" in
    --skip-tvos) SKIP_TVOS=1 ;;
    --stock-applemedia) STOCK_APPLEMEDIA=1 ;;
    *) echo 'Usage: scripts/build/build-apple-core.sh [--skip-tvos] [--stock-applemedia]' >&2; exit 2 ;;
  esac
done

if [[ "$SKIP_TVOS" == 0 ]]; then
  installed="$(rustup target list --installed)"
  missing=()
  for target in aarch64-apple-tvos aarch64-apple-tvos-sim; do
    grep -qx "$target" <<<"$installed" || missing+=("$target")
  done
  if [[ ${#missing[@]} -gt 0 ]]; then
    echo "ERROR: missing Rust target(s): ${missing[*]}" >&2
    echo "       Install them with: rustup target add ${missing[*]}" >&2
    echo "       Or build without tvOS: scripts/build/build-apple-core.sh --skip-tvos" >&2
    exit 1
  fi
fi

echo "==> iOS and macOS slices, and the shared Swift bindings"
bash scripts/build/build-ios-core.sh --release

if [[ "$SKIP_TVOS" == 1 ]]; then
  echo "==> Skipped tvOS; the xcframework has no tvOS slice, so the tvOS app will not link."
  exit 0
fi

if [[ ! -f build/tvos-deps/GStreamer.xcframework/Info.plist ]]; then
  echo "==> Fetching the pinned GStreamer tvOS XCFramework"
  bash scripts/build/fetch-tvos-gstreamer.sh
fi

if [[ "$STOCK_APPLEMEDIA" == 1 ]]; then
  echo "==> Using the framework's stock applemedia (--stock-applemedia); HEVC first frame is delayed by the 16-frame hold"
  export PHOTON_STOCK_APPLEMEDIA=1
elif ! bash scripts/build/build-gstreamer-patched-tvos.sh; then
  echo "WARNING: the patched applemedia build for tvOS failed; linking the stock plugin instead." >&2
  echo "         The app works, but HEVC first frame is delayed (the stock decoder holds 16 frames)." >&2
  echo "         Send the log above to fix it; --stock-applemedia skips the attempt." >&2
  export PHOTON_STOCK_APPLEMEDIA=1
fi

echo "==> tvOS simulator slice"
bash scripts/build/build-tvos-core.sh
echo "==> tvOS device slice"
bash scripts/build/build-tvos-core.sh --device
echo "==> Done: iOS, macOS and tvOS slices are all built from the same core revision."
