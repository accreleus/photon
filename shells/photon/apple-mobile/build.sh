#!/bin/bash
# Build the Photon iOS or tvOS simulator app, or a signed app for a real iPhone or Apple TV.
#
#   shells/photon/apple-mobile/build.sh ios|tvos [--release] [--fake-engine] [--no-media]
#   shells/photon/apple-mobile/build.sh ios|tvos --device [--install] [--release] [--fake-engine] [--no-media]
#
# --device: build for a real iPhone (aarch64-apple-ios, the iphoneos SDK, the framework's
# ios-arm64 slice) or Apple TV (aarch64-apple-tvos, appletvos, tvos-arm64) and sign it with Xcode's automatic signing
# (-allowProvisioningUpdates). The team is PHOTON_DEVELOPMENT_TEAM, else the Team ID (the
# certificate's OU) of the first valid "Apple Development" identity in the Keychain; nothing about
# the identity is written to the repository. PHOTON_IOS_BUNDLE_ID / PHOTON_TVOS_BUNDLE_ID override
# the bundle id (dev.photon.ios / dev.photon.tvos) if that App ID is taken. When a paired device
# of the platform is visible to `xcrun devicectl` (or PHOTON_DEVICE names one), the build targets
# it, so Xcode can register it for the development profile. --install (implies --device): then
# install the app on that device and launch it; with none connected it says so and exits 0 after
# the build. An Apple TV pairs with Xcode first (Window > Devices and Simulators, with the TV's
# Settings > Remotes and Devices > Remote App and Devices open).
#
# Debug (default): Rust's debug profile with the `seed` feature (the fixture seeds) and Xcode's
# Debug configuration. --release: Rust's release profile without it, and Xcode's Release.
#
# Media engine: core's GStreamer engine is linked when the official GStreamer XCFramework is in
# `build/tvos-deps/GStreamer.xcframework` (`scripts/build/fetch-tvos-gstreamer.sh` downloads the
# pinned, checksummed archive; it carries the iOS and tvOS slices). Without it, or with
# --no-media, the app is built with no engine and says so: the library offers no Launch. On tvOS,
# Photon's patched applemedia is used when `build/tvos-deps/photon-applemedia/<slice>/` holds it
# (`scripts/build/build-gstreamer-patched-tvos.sh`) and PHOTON_STOCK_APPLEMEDIA is not 1.
# The app has one OpenSSL, the version in docs/licenses/openssl-lock.json: `scripts/build/build-apple-media.sh` builds
# it and leaves the framework's out (about a minute the first time for a platform, then kept in `build/tvos-deps/media/`; needs jq).
# `scripts/release/check-apple-mobile-app.py` looks at the finished app. When it refuses one, the build fails and the app is
# kept beside its place, as Photon.refused.app.
#
# --fake-engine (debug only): every player is built with core's fake engine instead (loader steps,
# then synthetic frames, no network), for the `launch` seed. GStreamer is not linked.
#
# Rust: the stable toolchain (Photon's pinned 1.100.0 has no iOS/tvOS std installed on the build
# Mac; the tvOS targets are tier 2 with a prebuilt std on current stable). Needs xcodegen.
# Output: apple-mobile/xcode/build/<platform>/Build/Products/{Debug,Release}-<sdk>/Photon.app
# (--device: xcode/build/<platform>-device/Build/Products/{Debug,Release}-<iphoneos|appletvos>/Photon.app)
set -euo pipefail

# Throwaway worktrees do not need incremental caches (they roughly double a debug target dir);
# export CARGO_INCREMENTAL=1 to keep them.
: "${CARGO_INCREMENTAL:=0}"
export CARGO_INCREMENTAL
usage="usage: build.sh ios|tvos [--release] [--fake-engine] [--no-media]; build.sh ios|tvos --device [--install] [...]"
platform=${1:?$usage}
shift
profile=debug; configuration=Debug; release=0; fake=0; media=1; device=0; install=0
for arg in "$@"; do
  case "$arg" in
    --release) release=1 ;;
    --fake-engine) fake=1 ;;
    --no-media) media=0 ;;
    --device) device=1 ;;
    --install) device=1; install=1 ;;
    *) echo "$usage" >&2; exit 2 ;;
  esac
done
if [ "$release" = 1 ] && [ "$fake" = 1 ]; then
  echo "build.sh: --fake-engine is for debug builds only" >&2; exit 2
fi
features=()
if [ "$release" = 1 ]; then
  profile=release; configuration=Release; cargo_args=(--release)
else
  cargo_args=(); features+=(seed)
fi
here="$(cd "$(dirname "$0")" && pwd)"
root="$(cd "$here/../../.." && pwd)"
case "$platform" in
  ios)
    target=aarch64-apple-ios-sim; scheme=PhotonIOS; sdk=iphonesimulator
    gst_slice=ios-arm64_x86_64-simulator; media_target=ios-arm64-simulator; applemedia_slice=""
    # The archive's iOS applemedia carries `iosassetsrc`, over AssetsLibrary (iOS only).
    platform_libs="-framework AssetsLibrary"
    if [ "$device" = 1 ]; then
      target=aarch64-apple-ios; sdk=iphoneos; gst_slice=ios-arm64; media_target=ios-arm64
    fi ;;
  tvos)
    target=aarch64-apple-tvos-sim; scheme=PhotonTV; sdk=appletvsimulator
    gst_slice=tvos-arm64_x86_64-simulator; media_target=tvos-arm64-simulator; applemedia_slice=tvos-arm64-simulator
    platform_libs=""
    if [ "$device" = 1 ]; then
      target=aarch64-apple-tvos; sdk=appletvos; gst_slice=tvos-arm64; media_target=tvos-arm64; applemedia_slice=tvos-arm64
    fi ;;
  *) echo "$usage" >&2; exit 2 ;;
esac
toolchain=${PHOTON_MOBILE_TOOLCHAIN:-stable}
# C code in the graph (ring) otherwise targets the SDK version, not the app's deployment target.
export IPHONEOS_DEPLOYMENT_TARGET=17.0 TVOS_DEPLOYMENT_TARGET=17.0

# Where the finished app goes, and people install it from. Only an app that this run has made and checked stays there: a
# run that fails or is interrupted leaves none, not even an older one. Only a run that is killed outright after Xcode has
# written the new app can leave that one unchecked.
app="$here/xcode/build/$platform/Build/Products/$configuration-$sdk/Photon.app"
[ "$device" = 0 ] || app="$here/xcode/build/$platform-device/Build/Products/$configuration-$sdk/Photon.app"
app_checked=0; device_json=""
leave() {
  [ "$app_checked" = 1 ] || rm -rf "$app"
  [ -z "$device_json" ] || rm -f "$device_json"
}
trap leave EXIT
trap 'exit 130' INT
trap 'exit 143' TERM HUP
rm -rf "$app" # here already: a run that is killed outright does not come to its trap

# The app's extra link flags for the engine (Xcode setting PHOTON_MEDIA_LDFLAGS, empty otherwise).
media_ldflags=""
# The last check of the finished app: with the engine, the text of one OpenSSL, the lock's. A refused app is kept beside its
# place, to look at.
check_app() {
  local refused="${app%.app}.refused.app"
  rm -rf "$refused"
  if [ -n "$media_ldflags" ] && ! python3 -I -B "$root/scripts/release/check-apple-mobile-app.py" "$app"; then
    mv "$app" "$refused"
    echo "build.sh: the app is refused; it is now $refused" >&2
    exit 1
  fi
  app_checked=1
}
gst="${GSTREAMER_XCFRAMEWORK:-$root/build/tvos-deps/GStreamer.xcframework}/$gst_slice"
if [ "$fake" = 1 ]; then
  features+=(fake-engine)
  echo "==> Media: core's fake engine (debug; no GStreamer, no network)"
elif [ "$media" = 0 ]; then
  echo "==> Media: none (--no-media): the app cannot start sessions"
elif [ ! -f "$gst/libGStreamer.a" ]; then
  echo "==> Media: none: $gst/libGStreamer.a is missing (run scripts/build/fetch-tvos-gstreamer.sh)."
  echo "    The app is built without an engine and cannot start sessions."
else
  features+=(media)
  # The framework is fetched once and then kept, so one left from an earlier pin has to be caught
  # here: the descriptors below would otherwise call it $gst_version whatever it is.
  gst_version=1.28.10 # the pin in scripts/build/fetch-tvos-gstreamer.sh
  framework_version="$(awk '/^#define GST_VERSION_(MAJOR|MINOR|MICRO) / { gsub(/[()]/, "", $3); v = v (v == "" ? "" : ".") $3 }
    END { print v }' "$gst/Headers/gst/gstversion.h" 2>/dev/null || true)"
  if [ "$framework_version" != "$gst_version" ]; then
    echo "build.sh: $gst is GStreamer ${framework_version:-of unknown version}, the pin is $gst_version." >&2
    echo "  Run scripts/build/fetch-tvos-gstreamer.sh, then for tvOS scripts/build/build-gstreamer-patched-tvos.sh." >&2
    exit 1
  fi
  # What is linked: the slice's archive without its OpenSSL, and the lock's OpenSSL. The headers stay the framework's.
  "$root/scripts/build/build-apple-media.sh" "$media_target"
  linked="$root/build/tvos-deps/media/$media_target"
  # The official distribution is one monolithic archive, not separate Unix libraries. These
  # pkg-config descriptors describe that archive to the GStreamer and GLib sys crates, without
  # Homebrew (as the retired Swift tvOS build did). The staticlib does not bundle it: the app
  # links it below.
  pc="$root/build/tvos-deps/pkgconfig-$target"
  mkdir -p "$pc"
  for entry in glib-2.0 gobject-2.0 gio-2.0 gmodule-2.0 gstreamer-1.0 gstreamer-base-1.0 \
    gstreamer-app-1.0 gstreamer-sdp-1.0 gstreamer-video-1.0 gstreamer-webrtc-1.0 gstreamer-rtp-1.0; do
    version="$gst_version"
    case "$entry" in glib*|gobject*|gio*|gmodule*) version=2.82.4;; # cerbero's glib.recipe at the 1.28.10 tag
    esac
    cat > "$pc/$entry.pc" <<PCFILE
Name: $entry
Description: Official GStreamer $platform monolithic archive
Version: $version
Libs: -L$linked -lGStreamer
Cflags: -I$gst/Headers
PCFILE
  done
  export PKG_CONFIG_ALLOW_CROSS=1 PKG_CONFIG_LIBDIR="$pc" PKG_CONFIG_PATH="$pc"
  patched=""
  if [ -n "$applemedia_slice" ] && [ "${PHOTON_STOCK_APPLEMEDIA:-0}" != 1 ]; then
    candidate="$root/build/tvos-deps/photon-applemedia/$applemedia_slice/libphotonapplemedia.a"
    [ -f "$candidate" ] && patched="$candidate"
    if [ -n "$patched" ] && ! grep -q "^gst-plugins-bad $gst_version " "$root/build/tvos-deps/photon-applemedia/recipe"; then
      echo "build.sh: $patched was not built from GStreamer $gst_version sources." >&2
      echo "  Run scripts/build/build-gstreamer-patched-tvos.sh (or set PHOTON_STOCK_APPLEMEDIA=1)." >&2
      exit 1
    fi
  fi
  # What libGStreamer.a's objects need from the SDK (the list the retired Swift tvOS shell linked, plus
  # OpenGLES for the archive's GL plugin, which the stock plugin registry pulls in).
  sdk_libs="-framework AVFoundation -framework AudioToolbox -framework CoreAudio -framework CoreMedia -framework CoreVideo -framework VideoToolbox -framework OpenGLES -framework UIKit -lc++ -lz -liconv -lresolv $platform_libs"
  # OpenSSL_version is asked for by name, so that the app always holds the text that says which version it has.
  openssl_libs="$linked/libssl.a $linked/libcrypto.a -Wl,-u,_OpenSSL_version"
  media_ldflags="-L$linked -lGStreamer $openssl_libs $sdk_libs"
  # Core used to be built as a `cdylib` too (its UniFFI crate type), whose link needed these SDK
  # libraries; that crate type is gone. The flags are kept for any other link step Cargo runs here
  # (not re-verified on a device or simulator after the UniFFI removal). Nothing here ships: the
  # app links the staticlib.
  # With the patched applemedia, core registers it under its renamed entry point
  # (`gst_plugin_photonapplemedia_register`), so such a link needs the archive as well.
  link_args=""
  [ -n "$patched" ] && link_args="-C link-arg=$patched"
  for flag in $openssl_libs $sdk_libs; do link_args="$link_args -C link-arg=$flag"; done
  # Appended to whatever the caller already set for this target, never in its place.
  target_env=$(echo "$target" | tr '[:lower:]-' '[:upper:]_')
  rustflags_var="CARGO_TARGET_${target_env}_RUSTFLAGS"
  export "$rustflags_var=${!rustflags_var:+${!rustflags_var} }${link_args# }"
  if [ -n "$patched" ]; then
    features+=(tvos-patched-applemedia)
    media_ldflags="$patched $media_ldflags"
    echo "==> Media: core's GStreamer engine, Photon's patched applemedia ($patched)"
  else
    echo "==> Media: core's GStreamer engine over $gst (stock applemedia: HEVC is not advertised)"
  fi
fi

feature_args=()
if [ "${#features[@]}" -gt 0 ]; then
  feature_args=(--features "$(IFS=,; echo "${features[*]}")")
fi
(cd "$here/.." && cargo "+$toolchain" build --locked -p photon-apple-mobile --target "$target" \
  ${cargo_args[@]+"${cargo_args[@]}"} ${feature_args[@]+"${feature_args[@]}"})
mkdir -p "$here/xcode/lib/$platform"
# Where Cargo put it: CARGO_TARGET_DIR (absolute) when the caller set one, else the workspace's.
target_dir="${CARGO_TARGET_DIR:-$here/../target}"
cp "$target_dir/$target/$profile/libphoton_mobile.a" "$here/xcode/lib/$platform/"
# The bundle's versions (project.yml): CFBundleShortVersionString is core's MAJOR.MINOR.PATCH,
# CFBundleVersion BUILD_NUM (the CI run number) else 1, and PhotonBuildVersion the full
# version, pre-release included, which App Store Connect would refuse in either Apple key.
build_version="$(sed -n 's/^version = "\(.*\)"/\1/p' "$root/core/Cargo.toml" | head -1)"
[ -n "$build_version" ] || { echo "build.sh: no version in core/Cargo.toml" >&2; exit 1; }
marketing_version="${build_version%%[-+]*}"
bundle_build="${BUILD_NUM:-1}"
for v in "$marketing_version" "$bundle_build"; do
  if ! [[ "$v" =~ ^[0-9]+(\.[0-9]+){0,2}$ ]]; then
    echo "build.sh: '$v' is not a bundle version App Store Connect accepts (up to three integers)" >&2
    exit 1
  fi
done
version_args=(MARKETING_VERSION="$marketing_version" CURRENT_PROJECT_VERSION="$bundle_build"
  PHOTON_BUILD_VERSION="$build_version")
echo "==> Version: $build_version (CFBundleShortVersionString $marketing_version, CFBundleVersion $bundle_build)"
# The vendored UI crates' licence texts: project.yml makes the file a resource of both apps, and each
# built app is checked for it below.
licences="$root/scripts/release/mobile_backend_licences.py"
python3 "$licences" write "$platform" "$here/xcode/lib"
cd "$here/xcode"
xcodegen generate --quiet
if [ "$device" = 0 ]; then
  xcodebuild -project PhotonMobile.xcodeproj -scheme "$scheme" -configuration "$configuration" \
    -sdk "$sdk" -arch arm64 -derivedDataPath "build/$platform" CODE_SIGNING_ALLOWED=NO \
    PHOTON_MEDIA_LDFLAGS="$media_ldflags" "${version_args[@]}" build -quiet
  python3 "$licences" check "$platform" "$app"
  check_app
  echo "built: $app ($(du -sh "$app" | cut -f1); executable $(du -h "$app/Photon" | cut -f1))"
  exit 0
fi

# --device. The team: PHOTON_DEVELOPMENT_TEAM, else the OU (Team ID) of the first valid Apple
# Development certificate, matched by SHA-1 as scripts/build/photon-macos-app.sh does.
team="${PHOTON_DEVELOPMENT_TEAM:-}"
if [ -z "$team" ]; then
  sha=$(security find-identity -v -p codesigning 2>/dev/null \
    | awk -F'"' '$2 ~ /^Apple Development: / { split($1, f, " "); print f[2]; exit }' || true)
  if [ -n "$sha" ]; then
    team=$(security find-certificate -a -Z -p -c "Apple Development" 2>/dev/null \
      | awk -v h="$sha" '/^SHA-1 hash:/ { keep = ($3 == h) } keep && /-----BEGIN/, keep && /-----END/' \
      | openssl x509 -noout -subject -nameopt multiline 2>/dev/null \
      | awk -F'= *' '/organizationalUnitName/ { print $2; exit }' || true)
  fi
fi
if [ -z "$team" ]; then
  echo "build.sh: no valid Apple Development identity in the Keychain: sign in to Xcode" >&2
  echo "  (Settings > Accounts) or set PHOTON_DEVELOPMENT_TEAM" >&2
  exit 1
fi

# The device to build for and install on: PHOTON_DEVICE (a devicectl identifier, UDID or name),
# else the first physical, paired device of the platform devicectl lists. None: a generic build.
# (A physical device has no `reality` until it has been used for development; simulators say
# "simulated".)
pick_device='
import json, sys
want, platform = sys.argv[2], sys.argv[3]
for d in json.load(open(sys.argv[1]))["result"]["devices"]:
    hw, conn = d.get("hardwareProperties", {}), d.get("connectionProperties", {})
    if want:
        ok = want in (d.get("identifier"), hw.get("udid"), d.get("deviceProperties", {}).get("name")) \
            and hw.get("platform") == platform
    else:
        ok = hw.get("platform") == platform and hw.get("reality") != "simulated" \
            and conn.get("pairingState") == "paired"
    if ok:
        mode = d.get("deviceProperties", {}).get("developerModeStatus", "unknown")
        print(d["identifier"], hw.get("udid") or d["identifier"], mode)
        break
'
case "$platform" in
  ios) device_platform=iOS; device_kind=iPhone; bundle_id="${PHOTON_IOS_BUNDLE_ID:-dev.photon.ios}" ;;
  tvos) device_platform=tvOS; device_kind="Apple TV"; bundle_id="${PHOTON_TVOS_BUNDLE_ID:-dev.photon.tvos}" ;;
esac
device_json="$(mktemp -t photon-devices)"
phone=""; phone_udid=""; dev_mode=""
if xcrun devicectl list devices --json-output "$device_json" >/dev/null 2>&1; then
  picked=$(python3 -I -c "$pick_device" "$device_json" "${PHOTON_DEVICE:-}" "$device_platform" || true)
  [ -n "$picked" ] && read -r phone phone_udid dev_mode <<<"$picked"
fi
if [ -n "$phone" ] && [ "$dev_mode" = disabled ]; then
  # Xcode will not build for (or register) a device without Developer Mode; build generically.
  echo "==> Device: $phone_udid has Developer Mode off (Settings > Privacy & Security > Developer"
  echo "    Mode, then restart the $device_kind); building for generic $device_platform, not installing"
  phone=""; nodev_reason="Developer Mode is off on the $device_kind"
fi
if [ -n "$phone" ]; then
  destination="id=$phone_udid"
  echo "==> Device: $phone_udid"
else
  destination="generic/platform=$device_platform"
  if [ -n "${PHOTON_DEVICE:-}" ]; then
    echo "==> Device: PHOTON_DEVICE=$PHOTON_DEVICE is not listed by devicectl; generic $device_platform build"
  elif [ -z "${nodev_reason:-}" ]; then
    echo "==> Device: no paired $device_kind listed by devicectl; generic $device_platform build"
  fi
fi
xcodebuild -project PhotonMobile.xcodeproj -scheme "$scheme" -configuration "$configuration" \
  -destination "$destination" -derivedDataPath "build/$platform-device" \
  -allowProvisioningUpdates -allowProvisioningDeviceRegistration \
  CODE_SIGNING_ALLOWED=YES CODE_SIGN_STYLE=Automatic DEVELOPMENT_TEAM="$team" \
  PRODUCT_BUNDLE_IDENTIFIER="$bundle_id" PHOTON_MEDIA_LDFLAGS="$media_ldflags" \
  "${version_args[@]}" build -quiet
python3 "$licences" check "$platform" "$app"
check_app
echo "built: $app ($(du -sh "$app" | cut -f1); executable $(du -h "$app/Photon" | cut -f1))"
[ "$install" = 1 ] || exit 0
if [ -z "$phone" ]; then
  echo "==> ${nodev_reason:-No paired $device_kind is connected (xcrun devicectl list devices)}: built, not installed."
  exit 0
fi
xcrun devicectl device install app --device "$phone" "$app"
xcrun devicectl device process launch --device "$phone" --terminate-existing "$bundle_id"
