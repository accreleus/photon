#!/usr/bin/env bash
# Cross-build Photon's patched `applemedia` plugin for tvOS, as one static object per slice.
#
# WHY THIS EXISTS
#
# tvOS links GStreamer's official monolithic framework (fetch-tvos-gstreamer.sh), whose stock
# `vtdec` holds 16 HEVC frames before its first output: 267 ms at 60 fps (patch 0001 explains it).
# The macOS app loads a patched dylib instead (build-gstreamer-patched-macos.sh); tvOS cannot load
# plugins at runtime, so the patched plugin has to be linked in.
#
# HOW IT AVOIDS THE STOCK COPY
#
# The framework's libGStreamer.a still contains the stock applemedia objects. They are never
# linked, because nothing references them: the patched build renames its entry point to
# `gst_plugin_photonapplemedia_register`, the core calls that one (Cargo feature
# `tvos-patched-applemedia`), and no other symbol in the framework reaches into applemedia. The
# app does not link with -ObjC or -all_load, so an unreferenced archive member stays out. Every
# other symbol of the patched build is made local by a single-object prelink (`ld -r` with one
# exported symbol), so even if the stock objects were pulled in for some reason, the two could not
# collide or resolve into each other.
#
# Everything it needs comes from the pinned tvOS framework (headers) and the pinned
# gst-plugins-bad source with the shared, hash-checked patch list (scripts/lib/applemedia-patches.sh).
# Codecparsers are not bundled: the patched vtdec resolves them from the framework, which is the
# same GStreamer release.
#
# Output: build/tvos-deps/photon-applemedia/<slice>/libphotonapplemedia.a for the device slice
# (tvos-arm64) and the simulator slice (tvos-arm64-simulator), plus a `recipe` file naming the
# source and patch hashes. shells/photon/apple-mobile/build.sh links it into the core when present.
#
# Requires: Xcode with the tvOS SDKs, meson (>= 1.4), ninja, pkg-config, python3 (brew install
# meson ninja pkg-config), and glib-mkenums on PATH (Homebrew's glib provides it).
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
# shellcheck source=scripts/lib/log.sh
source "$REPO_ROOT/scripts/lib/log.sh"
photon_log "$@"
# shellcheck source=scripts/lib/applemedia-patches.sh
source "$REPO_ROOT/scripts/lib/applemedia-patches.sh"

log() { echo "==> $*"; }
fail() { echo "ERROR: $*" >&2; exit 1; }

export DEVELOPER_DIR="${DEVELOPER_DIR:-/Applications/Xcode.app/Contents/Developer}"
for tool in meson ninja pkg-config python3 shasum curl tar xcrun; do
    command -v "$tool" >/dev/null 2>&1 || fail "$tool is required and was not found (brew install meson ninja pkg-config)"
done
command -v glib-mkenums >/dev/null 2>&1 || fail "glib-mkenums not found on PATH (brew install glib)"

PATCH_DIR="$REPO_ROOT/third_party/patches/gst-plugins-bad"
CACHE_DIR="$REPO_ROOT/third_party/build/cache"
WORK="$REPO_ROOT/build/tvos-deps/applemedia-build"
OUT="$REPO_ROOT/build/tvos-deps/photon-applemedia"
XCF="${GSTREAMER_XCFRAMEWORK:-$REPO_ROOT/build/tvos-deps/GStreamer.xcframework}"
[[ -d "$XCF" ]] || fail "$XCF is missing; run scripts/build/fetch-tvos-gstreamer.sh first"

GST_VERSION="$APPLEMEDIA_GST_VERSION"
GLIB_VERSION="2.82.4" # the framework's, from cerbero's glib.recipe at the same tag
TARBALL="gst-plugins-bad-$GST_VERSION.tar.xz"
TARBALL_URL="https://gstreamer.freedesktop.org/src/gst-plugins-bad/$TARBALL"
EXPORTED_SYMBOL="gst_plugin_photonapplemedia_register"
DEPLOYMENT_TARGET="17.0"

recipe() {
    echo "gst-plugins-bad $GST_VERSION sha256 $APPLEMEDIA_TARBALL_SHA256"
    for entry in "${APPLEMEDIA_PATCHES[@]}"; do echo "patch $entry"; done
    echo "framework $(shasum -a 256 "$XCF/Info.plist" | awk '{print $1}')"
    echo "builder $(shasum -a 256 "${BASH_SOURCE[0]}" | awk '{print $1}')"
}

# Nothing to do when both slices exist and were built from this exact recipe. --force rebuilds.
if [[ "${1:-}" != "--force" ]] && [[ -f "$OUT/recipe" ]] \
    && [[ -f "$OUT/tvos-arm64/libphotonapplemedia.a" ]] \
    && [[ -f "$OUT/tvos-arm64-simulator/libphotonapplemedia.a" ]] \
    && [[ "$(cat "$OUT/recipe")" == "$(recipe)" ]]; then
    log "patched applemedia for tvOS is up to date ($OUT); --force rebuilds it"
    exit 0
fi
# A partial or stale output must not be linked while this runs, or after it fails.
rm -rf "$OUT"

# ---- source ---------------------------------------------------------------------------------
mkdir -p "$CACHE_DIR" "$WORK" "$OUT"
archive="$CACHE_DIR/$TARBALL"
if [[ ! -f "$archive" ]] || [[ "$(shasum -a 256 "$archive" | awk '{print $1}')" != "$APPLEMEDIA_TARBALL_SHA256" ]]; then
    log "fetching $TARBALL_URL"
    curl -fsSL --max-time 600 -o "$archive.partial" "$TARBALL_URL" || fail "could not fetch $TARBALL_URL"
    mv "$archive.partial" "$archive"
fi
actual_sha="$(shasum -a 256 "$archive" | awk '{print $1}')"
[[ "$actual_sha" == "$APPLEMEDIA_TARBALL_SHA256" ]] \
    || fail "$TARBALL sha256 is $actual_sha, expected $APPLEMEDIA_TARBALL_SHA256"
log "source sha256 verified: $actual_sha"

SRC_DIR="$WORK/gst-plugins-bad-$GST_VERSION"
rm -rf "$SRC_DIR"
tar -xf "$archive" -C "$WORK"
[[ -f "$SRC_DIR/sys/applemedia/vtdec.c" ]] || fail "unexpected tarball layout: $SRC_DIR"
applemedia_apply_patches "$SRC_DIR" "$PATCH_DIR" || fail "patching failed"

# ---- one slice ------------------------------------------------------------------------------
# build_slice <xcframework slice dir> <output slice name> <sdk> <clang target triple> <meson subsystem>
build_slice() {
    local gst_slice="$1" out_slice="$2" sdk="$3" triple="$4" subsystem="$5"
    local headers="$XCF/$gst_slice/Headers"
    [[ -f "$headers/gst/gst.h" ]] || fail "no GStreamer headers at $headers"
    [[ -f "$headers/gst/gl/gstglconfig.h" ]] \
        || fail "the tvOS framework has no GL headers ($headers/gst/gl/gstglconfig.h); applemedia needs them"
    local sdk_path
    sdk_path="$(xcrun --sdk "$sdk" --show-sdk-path)"
    local dir="$WORK/$out_slice"
    local pc="$dir/pkgconfig"
    rm -rf "$dir"
    mkdir -p "$pc"

    # The framework is one archive with one header tree. These descriptors describe it to meson
    # the way build-tvos-core.sh describes it to the Rust sys crates: headers only, nothing to link
    # here (this build makes a static library; the app links the framework).
    local name version
    for name in glib-2.0 gobject-2.0 gio-2.0 gmodule-2.0 gmodule-no-export-2.0 gthread-2.0 \
        gstreamer-1.0 gstreamer-base-1.0 gstreamer-net-1.0 gstreamer-controller-1.0 \
        gstreamer-pbutils-1.0 gstreamer-allocators-1.0 gstreamer-app-1.0 gstreamer-audio-1.0 \
        gstreamer-fft-1.0 gstreamer-riff-1.0 gstreamer-rtp-1.0 gstreamer-rtsp-1.0 \
        gstreamer-sdp-1.0 gstreamer-tag-1.0 gstreamer-video-1.0 gstreamer-gl-1.0 \
        gstreamer-gl-prototypes-1.0; do
        version="$GST_VERSION"
        case "$name" in glib*|gobject*|gio*|gmodule*|gthread*) version="$GLIB_VERSION" ;; esac
        {
            # tvOS GL is EAGL over GLES2, the same as the iOS framework it is built alongside.
            if [[ "$name" == gstreamer-gl-1.0 ]]; then
                echo "gl_apis=gles2"
                echo "gl_winsys=eagl"
                echo "gl_platforms=eagl"
            fi
            if [[ "$name" == glib-2.0 ]]; then
                echo "glib_mkenums=$(command -v glib-mkenums)"
                echo "glib_genmarshal=$(command -v glib-genmarshal || echo glib-genmarshal)"
            fi
            echo "Name: $name"
            echo "Description: Official GStreamer tvOS framework headers"
            echo "Version: $version"
            echo "Libs:"
            echo "Cflags: -I$headers"
        } >"$pc/$name.pc"
    done

    # Renaming the entry point is what keeps the stock plugin out of the link (see the top).
    local flags="'-target', '$triple', '-isysroot', '$sdk_path', \
'-Dgst_plugin_applemedia_register=$EXPORTED_SYMBOL', \
'-Dgst_plugin_applemedia_get_desc=gst_plugin_photonapplemedia_get_desc'"
    local cc cxx
    cc="$(xcrun --sdk "$sdk" --find clang)"
    cxx="$(xcrun --sdk "$sdk" --find clang++)"
    cat >"$dir/cross.ini" <<INI
[binaries]
c = '$cc'
cpp = '$cxx'
objc = '$cc'
objcpp = '$cxx'
ar = '$(xcrun --sdk "$sdk" --find ar)'
strip = '$(xcrun --sdk "$sdk" --find strip)'
pkg-config = '$(command -v pkg-config)'

[built-in options]
c_args = [$flags]
cpp_args = [$flags]
objc_args = [$flags]
objcpp_args = [$flags]
c_link_args = ['-target', '$triple', '-isysroot', '$sdk_path']
cpp_link_args = ['-target', '$triple', '-isysroot', '$sdk_path']
objc_link_args = ['-target', '$triple', '-isysroot', '$sdk_path']
objcpp_link_args = ['-target', '$triple', '-isysroot', '$sdk_path']

[properties]
needs_exe_wrapper = true

[host_machine]
system = 'darwin'
subsystem = '$subsystem'
kernel = 'xnu'
cpu_family = 'aarch64'
cpu = 'arm64'
endian = 'little'
INI

    log "configuring meson for $out_slice ($triple)"
    PKG_CONFIG_LIBDIR="$pc" PKG_CONFIG_PATH="$pc" meson setup "$dir/build" "$SRC_DIR" \
        --cross-file "$dir/cross.ini" \
        --wrap-mode=nofallback \
        --default-library=static \
        --buildtype=release \
        -Dauto_features=disabled \
        -Dapplemedia=enabled \
        -Dgl=enabled \
        -Dorc=disabled \
        -Dtests=disabled \
        -Dexamples=disabled \
        -Dintrospection=disabled \
        -Dnls=disabled \
        -Ddoc=disabled \
        || fail "meson setup failed for $out_slice (see the meson log above and $dir/build/meson-logs/meson-log.txt)"

    log "building applemedia for $out_slice"
    ninja -C "$dir/build" sys/applemedia/libgstapplemedia.a || fail "ninja failed for $out_slice"
    local built="$dir/build/sys/applemedia/libgstapplemedia.a"
    [[ -f "$built" ]] || fail "the build produced no $built"

    # Single-object prelink: every symbol but the entry point becomes local.
    local objects="$dir/objects"
    mkdir -p "$objects"
    (cd "$objects" && xcrun --sdk "$sdk" ar -x "$built")
    local merged="$dir/photonapplemedia.o"
    xcrun --sdk "$sdk" clang -target "$triple" -isysroot "$sdk_path" -r -nostdlib \
        -Wl,-exported_symbol,"_$EXPORTED_SYMBOL" \
        -o "$merged" "$objects"/*.o || fail "prelink failed for $out_slice"

    # Proof before packaging: the entry point is the only global definition, and it is Photon's
    # build (patch 0003's marker), not a stock one.
    local globals
    globals="$(xcrun --sdk "$sdk" nm -gU "$merged" | awk '{print $NF}')"
    [[ "$globals" == "_$EXPORTED_SYMBOL" ]] \
        || fail "expected only _$EXPORTED_SYMBOL to be global in $merged, found: $globals"
    grep -q "photon-patched" "$merged" || fail "$merged does not carry the photon-patched marker"

    mkdir -p "$OUT/$out_slice"
    rm -f "$OUT/$out_slice/libphotonapplemedia.a"
    xcrun --sdk "$sdk" ar -rcs "$OUT/$out_slice/libphotonapplemedia.a" "$merged"
    log "built $OUT/$out_slice/libphotonapplemedia.a"
}

build_slice tvos-arm64 tvos-arm64 appletvos "arm64-apple-tvos$DEPLOYMENT_TARGET" tvos
build_slice tvos-arm64_x86_64-simulator tvos-arm64-simulator appletvsimulator \
    "arm64-apple-tvos$DEPLOYMENT_TARGET-simulator" tvos-simulator

recipe >"$OUT/recipe"
log "done: patched applemedia for tvOS in $OUT (recipe in $OUT/recipe)"
echo "    Next: shells/photon/apple-mobile/build.sh links it into the tvOS app."
