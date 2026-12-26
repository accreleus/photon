#!/usr/bin/env bash
# Build libidn2.0.dylib from the pinned libidn2 source without gl/progname.c.
#
#   scripts/build/build-libidn2-macos.sh
#
# gl/progname.c is under GPL-3.0-or-later, without the Lesser option that the rest of the library
# has. Upstream compiles it into the library for its command-line tool; nothing in the library calls
# it. third_party/patches/libidn2/ takes it off the list of sources, and this script also deletes it
# from the source tree, so that a build which still wanted it would stop.
#
# Everything else is as Homebrew builds the library: the same source archive, `configure` arguments,
# optimisation level and deployment target, against Homebrew's libunistring and libintl. The result is
# compared with Homebrew's library before it is kept: the same install name, versions, architecture,
# deployment target, linked libraries and exported symbols.
#
# It fetches one source archive (SHA-256 checked), applies one patch (SHA-256 checked), and leaves the
# library in third_party/build/libidn2/. It installs nothing and changes nothing outside
# third_party/build/. About half a minute.
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
# shellcheck source=scripts/lib/log.sh
source "$REPO_ROOT/scripts/lib/log.sh"
photon_log "$@"

VERSION="2.3.8"
TARBALL="libidn2-$VERSION.tar.gz"
TARBALL_URL="https://ftpmirror.gnu.org/gnu/libidn/$TARBALL"
TARBALL_MIRROR="https://ftp.gnu.org/gnu/libidn/$TARBALL"
TARBALL_SHA256="f557911bf6171621e1f72ff35f5b1825bb35b52ed45325dcdee931e5d3c0787a"
PATCH="$REPO_ROOT/third_party/patches/libidn2/0001-gl-leave-progname-out-of-the-library.patch"
PATCH_SHA256="222aaad431baedfcda4081e4024b1e5104a2f405875a69bafb91526369f81c89"

BUILD_ROOT="$REPO_ROOT/third_party/build"
OUT_DIR="$BUILD_ROOT/libidn2"
CACHE_DIR="$BUILD_ROOT/cache"
LIBRARY="libidn2.0.dylib"
JOBS="${PHOTON_LIBIDN2_JOBS:-4}"

log() { echo "==> $*"; }
fail() { echo "ERROR: $*" >&2; exit 1; }
sha256_of() { shasum -a 256 "$1" | awk '{print $1}'; }

for tool in clang make patch shasum otool nm curl tar brew; do
    command -v "$tool" >/dev/null 2>&1 || fail "$tool is required and was not found"
done

PREFIX="$(brew --prefix libidn2)"
UNISTRING="$(brew --prefix libunistring)"
GETTEXT="$(brew --prefix gettext)"
BOTTLED="$PREFIX/lib/$LIBRARY"
[[ -f "$BOTTLED" ]] || fail "Homebrew's libidn2 is not installed ($BOTTLED); the build is compared with it"

# What a program that links the library can see of it, one item a line.
min_os() { otool -l "$1" | awk '/cmd LC_BUILD_VERSION/ { found = 1 } found && $1 == "minos" { print $2; exit }'; }
interface() {
    echo "architecture $(lipo -archs "$1")"
    echo "deployment target $(min_os "$1")"
    otool -L "$1" | sed -n '2s/^[[:space:]]*/itself: /p'
    # Without versions: they are those of the libraries that happen to be installed.
    otool -L "$1" | sed -n '3,$s/^[[:space:]]*\([^ ]*\) .*/links \1/p'
    nm -gU "$1" | awk '{ print "exports", $2, $3 }' | sort
}

rm -rf "$OUT_DIR"
mkdir -p "$CACHE_DIR" "$OUT_DIR"

# ---- source ---------------------------------------------------------------------------------
archive="$CACHE_DIR/$TARBALL"
if [[ -f "$archive" && "$(sha256_of "$archive")" == "$TARBALL_SHA256" ]]; then
    log "using cached $TARBALL"
else
    log "fetching $TARBALL_URL"
    curl -fsSL --max-time 300 -o "$archive.partial" "$TARBALL_URL" \
        || curl -fsSL --max-time 300 -o "$archive.partial" "$TARBALL_MIRROR" \
        || fail "could not fetch $TARBALL"
    mv "$archive.partial" "$archive"
fi
[[ "$(sha256_of "$archive")" == "$TARBALL_SHA256" ]] \
    || fail "$TARBALL sha256 is $(sha256_of "$archive"), expected $TARBALL_SHA256"
[[ "$(sha256_of "$PATCH")" == "$PATCH_SHA256" ]] \
    || fail "${PATCH##*/} sha256 is $(sha256_of "$PATCH"), expected $PATCH_SHA256"
log "source sha256 verified: $TARBALL_SHA256"

# Extracted fresh every time, as for the applemedia plugin.
SRC_DIR="$BUILD_ROOT/libidn2-$VERSION"
rm -rf "$SRC_DIR"
tar -xf "$archive" -C "$BUILD_ROOT"
[[ -f "$SRC_DIR/gl/progname.c" ]] || fail "unexpected layout of $TARBALL"

# ---- patch ----------------------------------------------------------------------------------
log "applying ${PATCH##*/} ($PATCH_SHA256)"
# With the time stamps of the archive: a Makefile.am newer than what was made from it starts automake.
touch -r "$SRC_DIR/gl/Makefile.in" "$SRC_DIR/.time"
patch -p1 --directory="$SRC_DIR" --input="$PATCH" --silent || fail "${PATCH##*/} did not apply"
touch -r "$SRC_DIR/.time" "$SRC_DIR/gl/Makefile.am" "$SRC_DIR/gl/Makefile.in"
rm -f "$SRC_DIR/.time" "$SRC_DIR/gl/progname.c" "$SRC_DIR/gl/progname.h"

# ---- build ----------------------------------------------------------------------------------
# In an environment of its own, so that flags or tools of the caller do not get in.
# - `am_cv_func_iconv_works`: `configure` refuses the system's iconv, and Homebrew overrules it for some
#   bottles and not for others. The installed library shows which it is: it is linked with libiconv, or
#   not. The answers are the same, because libunistring converts for the library.
# - `-ffile-prefix-map` keeps the folder out of the result.
deployment_target="$(min_os "$BOTTLED")"
[[ "$deployment_target" =~ ^[0-9]+(\.[0-9]+)*$ ]] || fail "cannot read the deployment target of $BOTTLED"
iconv_works=no
[[ "$(otool -L "$BOTTLED")" == */libiconv.* ]] && iconv_works=yes
in_clean_environment() {
    env -i HOME="$HOME" TMPDIR="${TMPDIR:-/tmp}" PATH=/usr/bin:/bin:/usr/sbin:/sbin LC_ALL=C \
        ${DEVELOPER_DIR:+DEVELOPER_DIR="$DEVELOPER_DIR"} \
        CONFIG_SITE=/dev/null am_cv_func_iconv_works="$iconv_works" \
        MACOSX_DEPLOYMENT_TARGET="$deployment_target" "$@"
}
cd "$SRC_DIR"
log "configuring (deployment target $deployment_target, iconv: $iconv_works)"
in_clean_environment ./configure \
    --prefix="$PREFIX" --libdir="$PREFIX/lib" --with-packager=Homebrew \
    --disable-debug --disable-dependency-tracking --disable-silent-rules \
    --with-libintl-prefix="$GETTEXT" \
    CC=clang CFLAGS="-Os -ffile-prefix-map=$SRC_DIR=." \
    CPPFLAGS="-I$UNISTRING/include -I$GETTEXT/include" \
    LDFLAGS="-L$UNISTRING/lib -L$GETTEXT/lib -Wl,-headerpad_max_install_names" \
    >configure.out 2>&1 || { tail -20 configure.out >&2; fail "configure failed"; }
# The library and the two helper libraries it is linked with; not the tool.
log "building the library"
for target in "gl all" "unistring all" "lib libidn2.la"; do
    in_clean_environment make -C "${target%% *}" -j"$JOBS" "${target##* }" >>make.out 2>&1 \
        || { tail -20 make.out >&2; fail "make failed in ${target%% *}"; }
done
built="$SRC_DIR/lib/.libs/$LIBRARY"
[[ -f "$built" ]] || fail "the build made no $LIBRARY"

# ---- compare --------------------------------------------------------------------------------
if nm "$built" | grep -E ' _(set_)?program_name(\.|$)' >&2; then
    fail "the library contains progname.c"
fi
interface "$BOTTLED" >"$SRC_DIR/interface.homebrew"
interface "$built" >"$SRC_DIR/interface.built"
diff "$SRC_DIR/interface.homebrew" "$SRC_DIR/interface.built" >&2 \
    || fail "the library differs from Homebrew's in more than progname.c (above: < Homebrew's, > this one)"

cp "$built" "$OUT_DIR/$LIBRARY"
# stage-gstreamer-macos.sh uses the library only beside the installed package it was compared with.
printf '%s\n' "$VERSION" >"$OUT_DIR/version"
log "built $OUT_DIR/$LIBRARY"
log "library sha256 $(sha256_of "$OUT_DIR/$LIBRARY")"
echo "    The same compiler, SDK and installed libraries give the same file again; others do not, so"
echo "    the hash names one file. The recipe is the source, the patch and this script."
