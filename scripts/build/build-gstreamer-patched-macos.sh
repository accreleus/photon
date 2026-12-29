#!/usr/bin/env bash
# Rebuild libgstapplemedia.dylib from pinned gst-plugins-bad source with Photon's patches.
#
# WHY THIS EXISTS
#
# GStreamer's `vtdec` does not read the HEVC SPS. It assumes the largest level's picture-size
# limit for every stream, computes a 16-frame decoded picture buffer, and holds it — 266.67 ms at
# 60 fps — even for a stream whose SPS declares `sps_max_num_reorder_pics = 0`, which is what
# Quasar's encoder produces. Measured at 269 ms against 0.62 ms for H.264 on the same rig
# (docs/evidence/hevc-decode-latency-2026-09-03.md, accreleus/photon#116). There is no property to
# turn it off, so the only fix that does not give up HEVC is a patched plugin.
#
# WHAT IT DOES NOT DO
#
# It does not install anything, does not touch the Homebrew prefix, and does not replace any file
# outside this repository's build directory. It fetches one pinned source tarball, verifies its
# SHA-256, applies patches whose SHA-256s are also verified, builds ONE plugin, and leaves the
# result in third_party/build/. `stage-gstreamer-macos.sh` picks it up only when
# PHOTON_PATCHED_APPLEMEDIA=1 is set, as `photon-macos-app.sh` does.
#
# LGPL: gst-plugins-bad is LGPL-2.1-or-later. Redistributing a modified build obliges us to ship
# the modifications and the means to rebuild and relink. The patch is in-tree, this script is the
# means, and docs/licenses/gstreamer-macos.md carries the notice. Do not remove any of the three.
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
# shellcheck source=scripts/lib/log.sh
source "$REPO_ROOT/scripts/lib/log.sh"
photon_log "$@"
PATCH_DIR="$REPO_ROOT/third_party/patches/gst-plugins-bad"
BUILD_ROOT="$REPO_ROOT/third_party/build"
OUT_DIR="$BUILD_ROOT/applemedia"
CACHE_DIR="$BUILD_ROOT/cache"

# shellcheck source=scripts/lib/applemedia-patches.sh
source "$REPO_ROOT/scripts/lib/applemedia-patches.sh"

# Pinned source. The tarball is the upstream release of the same version Homebrew builds, from
# GStreamer's own release server; the hash is what makes it a pin rather than a download. The pin
# and the patch list live in scripts/lib/applemedia-patches.sh, shared with the tvOS build.
GST_VERSION="$APPLEMEDIA_GST_VERSION"
TARBALL="gst-plugins-bad-$GST_VERSION.tar.xz"
TARBALL_URL="https://gstreamer.freedesktop.org/src/gst-plugins-bad/$TARBALL"
TARBALL_SHA256="$APPLEMEDIA_TARBALL_SHA256"

log() { echo "==> $*"; }
fail() { echo "ERROR: $*" >&2; exit 1; }

for tool in meson ninja pkg-config shasum install_name_tool otool curl tar; do
    command -v "$tool" >/dev/null 2>&1 || fail "$tool is required and was not found"
done

GST_PREFIX="$(brew --prefix gstreamer)"
[[ -d "$GST_PREFIX" ]] || fail "Homebrew gstreamer is not installed"
export PKG_CONFIG_PATH="$GST_PREFIX/lib/pkgconfig"
installed_version="$(pkg-config --modversion gstreamer-1.0)"
if [[ "$installed_version" != "$GST_VERSION" ]]; then
    # A plugin built against different headers than it will load beside is the kind of mismatch
    # that fails at runtime, in the decoder, on a rig. So the plugin is always built from the
    # source of the INSTALLED version. A release requires that to be the pin. A dev build (Homebrew
    # has moved on) may build a newer patch release of the same minor: its source is checked
    # against the SHA-256 GStreamer publishes beside the tarball (or PHOTON_GST_SOURCE_SHA256), and
    # the patches must still apply. The stager only uses a plugin whose recorded version matches
    # the installed runtime (see the gstreamer-version stamp below).
    if [[ "${PHOTON_RELEASE_STAGING:-0}" == "1" ]]; then
        fail "installed GStreamer is $installed_version but a release pins $GST_VERSION"
    fi
    if [[ "${installed_version%.*}" != "${GST_VERSION%.*}" ]]; then
        fail "installed GStreamer is $installed_version; the patches are for the ${GST_VERSION%.*} series"
    fi
    echo "WARNING: DEV build: building the patched plugin for the installed GStreamer" \
        "$installed_version (Photon pins $GST_VERSION). Not for release." >&2
    GST_VERSION="$installed_version"
    TARBALL="gst-plugins-bad-$GST_VERSION.tar.xz"
    TARBALL_URL="https://gstreamer.freedesktop.org/src/gst-plugins-bad/$TARBALL"
    if [[ -n "${PHOTON_GST_SOURCE_SHA256:-}" ]]; then
        TARBALL_SHA256="$PHOTON_GST_SOURCE_SHA256"
    else
        TARBALL_SHA256="$(curl -fsSL --max-time 60 "$TARBALL_URL.sha256sum" | awk '{print $1}')" \
            || fail "could not fetch $TARBALL_URL.sha256sum; set PHOTON_GST_SOURCE_SHA256 to verify by hand"
    fi
    [[ "$TARBALL_SHA256" =~ ^[0-9a-f]{64}$ ]] || fail "no usable SHA-256 for $TARBALL"
    log "expecting $TARBALL sha256 $TARBALL_SHA256"
fi

mkdir -p "$CACHE_DIR" "$OUT_DIR"
# An earlier build is not to be taken for this one when this one fails.
rm -f "$OUT_DIR/libgstapplemedia.dylib" "$OUT_DIR/gstreamer-version"

# ---- source ---------------------------------------------------------------------------------
archive="$CACHE_DIR/$TARBALL"
if [[ -f "$archive" ]] && [[ "$(shasum -a 256 "$archive" | awk '{print $1}')" == "$TARBALL_SHA256" ]]; then
    log "using cached $TARBALL"
else
    log "fetching $TARBALL_URL"
    curl -fsSL --max-time 600 -o "$archive.partial" "$TARBALL_URL" \
        || fail "could not fetch $TARBALL_URL"
    mv "$archive.partial" "$archive"
fi
actual_sha="$(shasum -a 256 "$archive" | awk '{print $1}')"
[[ "$actual_sha" == "$TARBALL_SHA256" ]] \
    || fail "$TARBALL sha256 is $actual_sha, expected $TARBALL_SHA256"
log "source sha256 verified: $actual_sha"

# Extracted fresh every time. An incrementally patched tree is a tree whose contents nobody can
# state, and the whole point of this script is to be able to state them.
SRC_DIR="$BUILD_ROOT/gst-plugins-bad-$GST_VERSION"
rm -rf "$SRC_DIR"
tar -xf "$archive" -C "$BUILD_ROOT"
[[ -f "$SRC_DIR/sys/applemedia/vtdec.c" ]] || fail "unexpected tarball layout: $SRC_DIR"

# ---- patches --------------------------------------------------------------------------------
applemedia_apply_patches "$SRC_DIR" "$PATCH_DIR" || fail "patching failed"

# ---- build ----------------------------------------------------------------------------------
# Only applemedia. `auto_features=disabled` turns every optional plugin off, then applemedia and
# the GL support it links are turned back on individually — so this builds one plugin and the
# static helpers it needs, not the several hundred in gst-plugins-bad.
#
# The extra include path is not optional: gstglconfig.h is a generated header that Homebrew
# installs under lib/gstreamer-1.0/include rather than include/, and nothing in the .pc files
# points at it, so applemedia's GL sources will not compile without it.
GL_INCLUDE="$GST_PREFIX/lib/gstreamer-1.0/include"
[[ -f "$GL_INCLUDE/gst/gl/gstglconfig.h" ]] || fail "gstglconfig.h not found under $GL_INCLUDE"

build_dir="$SRC_DIR/_build"
log "configuring meson (applemedia only)"
CFLAGS="-I$GL_INCLUDE" OBJCFLAGS="-I$GL_INCLUDE" meson setup "$build_dir" "$SRC_DIR" \
    -Dauto_features=disabled \
    -Dapplemedia=enabled \
    -Dgl=enabled \
    -Dtests=disabled \
    -Dexamples=disabled \
    -Dintrospection=disabled \
    -Ddoc=disabled \
    --buildtype=release >/dev/null || fail "meson setup failed"

log "building"
ninja -C "$build_dir" sys/applemedia/libgstapplemedia.dylib >/dev/null || fail "ninja failed"

built="$build_dir/sys/applemedia/libgstapplemedia.dylib"
[[ -f "$built" ]] || fail "build produced no plugin at $built"

# ---- relink ---------------------------------------------------------------------------------
# The build links libgstcodecparsers by @rpath, because in a full gst-plugins-bad build it sits
# alongside. Here it does not: the plugin must use the copy shipped with the pinned GStreamer,
# which is the same version and the same ABI. Left as @rpath it would fail to load outside the
# build tree, and stage-gstreamer-macos.sh would have nothing to bundle.
cp -f "$built" "$OUT_DIR/libgstapplemedia.dylib"
while IFS= read -r dependency; do
    case "$dependency" in
        @rpath/libgstapplemedia.dylib) continue ;;
        @rpath/*)
            name="${dependency#@rpath/}"
            resolved="$GST_PREFIX/lib/$name"
            [[ -f "$resolved" ]] || fail "cannot resolve $dependency against $GST_PREFIX/lib"
            install_name_tool -change "$dependency" "$resolved" "$OUT_DIR/libgstapplemedia.dylib" \
                2> >(grep -v 'will invalidate the code signature' >&2 || true)
            log "relinked $dependency -> $resolved"
            ;;
    esac
done < <(otool -L "$OUT_DIR/libgstapplemedia.dylib" | tail -n +2 | awk '{print $1}')

linked="$(otool -L "$OUT_DIR/libgstapplemedia.dylib" | tail -n +2 | awk '{print $1}')" \
    || fail "could not read what $OUT_DIR/libgstapplemedia.dylib links"
if [[ "$linked" =~ @rpath/libgst[^[:space:]]*-1\.0\.0\.dylib ]]; then
    fail "the built plugin still resolves a GStreamer library by @rpath"
fi

# The GStreamer version this plugin was built against. stage-gstreamer-macos.sh stages the patched
# plugin only beside that same runtime version; a plugin with no stamp predates it and was built
# for the pin.
printf '%s\n' "$GST_VERSION" > "$OUT_DIR/gstreamer-version"

plugin_sha="$(shasum -a 256 "$OUT_DIR/libgstapplemedia.dylib" | awk '{print $1}')"
log "built $OUT_DIR/libgstapplemedia.dylib"
log "plugin sha256 $plugin_sha"
echo
echo "    The build is NOT reproducible byte-for-byte — the linker records paths and timestamps —"
echo "    so this hash identifies one artifact, not the recipe. The recipe is the pinned source"
echo "    hash plus the patch hashes above, and those are what the release lock records."
echo
echo "    Use it with:  PHOTON_PATCHED_APPLEMEDIA=1 scripts/build/stage-gstreamer-macos.sh <Photon.app>"
echo "    Or directly:  GST_PLUGIN_PATH=$OUT_DIR <binary>"
