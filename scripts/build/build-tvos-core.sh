#!/usr/bin/env bash
# Build the tvOS media adapter and add its slice without deleting existing Apple slices.
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
# shellcheck source=scripts/lib/log.sh
source "$ROOT/scripts/lib/log.sh"
photon_log "$@"
cd "$ROOT"
export DEVELOPER_DIR="${DEVELOPER_DIR:-/Applications/Xcode.app/Contents/Developer}"
export TVOS_DEPLOYMENT_TARGET=17.0
TARGET=aarch64-apple-tvos-sim
SLICE=tvos-arm64_x86_64-simulator
SDK=appletvsimulator
APPLEMEDIA_SLICE=tvos-arm64-simulator
# Release by default: the packaged slice is what the app ships and runs, so it must be optimised
# and must not carry the `debug_assertions`-only autodetect tracers (extra control-plane requests
# around launch and capability posts). `--debug` opts back in for local diagnosis.
PROFILE=release
for arg in "$@"; do
  case "$arg" in
    --device) TARGET=aarch64-apple-tvos; SLICE=tvos-arm64; SDK=appletvos; APPLEMEDIA_SLICE=tvos-arm64 ;;
    --debug) PROFILE=debug ;;
    *) echo 'Usage: scripts/build/build-tvos-core.sh [--device] [--debug]' >&2; exit 2 ;;
  esac
done
PROFILE_FLAG=()
[[ "$PROFILE" == release ]] && PROFILE_FLAG=(--release)
GST="${GSTREAMER_XCFRAMEWORK:-$ROOT/build/tvos-deps/GStreamer.xcframework}/$SLICE"
[[ -f "$GST/libGStreamer.a" ]] || { echo 'Download/extract the official GStreamer 1.28.6 XCFramework to build/tvos-deps first.' >&2; exit 1; }
XC="$ROOT/shells/apple-shared/Artifacts/QuasarCoreFFI.xcframework"
[[ -d "$XC" ]] || { echo 'Run scripts/build/build-ios-core.sh first to provide the existing Apple slices and generated headers.' >&2; exit 1; }
PC="$ROOT/build/tvos-deps/pkgconfig-$TARGET"
mkdir -p "$PC"
# The upstream distribution is one archive rather than separate Unix libraries. These local
# pkg-config descriptors describe that archive to the Rust sys crates, without host Homebrew.
for entry in glib-2.0 gobject-2.0 gio-2.0 gmodule-2.0 gstreamer-1.0 gstreamer-base-1.0 gstreamer-app-1.0 gstreamer-sdp-1.0 gstreamer-video-1.0 gstreamer-webrtc-1.0 gstreamer-rtp-1.0; do
  version=1.28.6
  case "$entry" in glib*|gobject*|gio*|gmodule*) version=2.86.3;; esac
  cat > "$PC/$entry.pc" <<PCFILE
Name: $entry
Description: Official GStreamer tvOS monolithic archive
Version: $version
Libs: -L$GST -lGStreamer
Cflags: -I$GST/Headers
PCFILE
done
export PKG_CONFIG_ALLOW_CROSS=1 PKG_CONFIG_LIBDIR="$PC" PKG_CONFIG_PATH="$PC"
SDKROOT="$(xcrun --sdk "$SDK" --show-sdk-path)"
export SDKROOT
# Photon's patched applemedia (build-gstreamer-patched-tvos.sh), when built and not opted out:
# the core then registers it instead of the framework's stock plugin, and it is folded into the
# core's static library below, so the app links it with no project change.
PATCHED_APPLEMEDIA="$ROOT/build/tvos-deps/photon-applemedia/$APPLEMEDIA_SLICE/libphotonapplemedia.a"
FEATURES=gstreamer-macos
if [[ "${PHOTON_STOCK_APPLEMEDIA:-0}" != 1 && -f "$PATCHED_APPLEMEDIA" ]]; then
  FEATURES=gstreamer-macos,tvos-patched-applemedia
  echo "==> Linking Photon's patched applemedia ($PATCHED_APPLEMEDIA)"
else
  PATCHED_APPLEMEDIA=""
  echo "==> Linking the framework's stock applemedia (HEVC decode holds 16 frames; see build-gstreamer-patched-tvos.sh)"
fi
# Build staticlib only: the shell owns final linkage of the monolithic GStreamer archive.
cargo rustc -p quasar-client-core --lib --target "$TARGET" --target-dir target/tvos \
  ${PROFILE_FLAG[@]+"${PROFILE_FLAG[@]}"} --features "$FEATURES" --crate-type staticlib
if [[ "${TVOS_BUILD_ONLY:-0}" == 1 ]]; then exit 0; fi
STAGE="$(mktemp -d "$ROOT/build/tvos-xc.XXXXXX")"
trap 'rm -rf "$STAGE"' EXIT
CORE_LIB="$ROOT/target/tvos/$TARGET/$PROFILE/libquasar_client_core.a"
if [[ -n "$PATCHED_APPLEMEDIA" ]]; then
  xcrun --sdk "$SDK" libtool -static -o "$STAGE/libquasar_client_core.a" "$CORE_LIB" "$PATCHED_APPLEMEDIA"
  CORE_LIB="$STAGE/libquasar_client_core.a"
fi
python3 - "$XC" "$STAGE" "$CORE_LIB" "$TARGET" <<'PY'
import pathlib,plistlib,subprocess,sys
xc,stage,lib,target=map(pathlib.Path,sys.argv[1:])
info=plistlib.loads((xc/'Info.plist').read_bytes())
sim=str(target).endswith('-sim'); args=['xcodebuild','-create-xcframework']; headers=None
for entry in info['AvailableLibraries']:
    folder=xc/entry['LibraryIdentifier']
    headers=headers or folder/entry['HeadersPath']
    if entry['SupportedPlatform']=='tvos' and (entry.get('SupportedPlatformVariant')=='simulator')==sim: continue
    args+=['-library',str(folder/entry['LibraryPath']),'-headers',str(folder/entry['HeadersPath'])]
args+=['-library',str(lib),'-headers',str(headers),'-output',str(stage/'QuasarCoreFFI.xcframework')]
subprocess.run(args,check=True)
PY
# Stage successfully before replacing the generated artifact.
mv "$XC" "$STAGE/previous.xcframework"
mv "$STAGE/QuasarCoreFFI.xcframework" "$XC"
echo "Packaged $TARGET ($PROFILE) in $XC"
