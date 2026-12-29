#!/usr/bin/env bash
# Build libnice.10.dylib from the pinned libnice source with OpenSSL as its crypto library.
#
#   scripts/build/build-libnice-macos.sh
#
# libnice signs STUN messages with GnuTLS or with OpenSSL. Homebrew builds it with GnuTLS, which brings seven
# more libraries along. The app has OpenSSL already, for DTLS and SRTP. No source file is changed: it is
# libnice's own option, `-Dcrypto-library=openssl`. Its assertions stay on, as in Homebrew's.
#
# Everything else is as Homebrew builds the library: the same source archive, options, optimisation level and
# deployment target, without the GStreamer plugin, which is a package of its own (libnice-gstreamer). The result
# is compared with Homebrew's library before it is kept. It must have the same install name, versions,
# architecture, deployment target and exported symbols, and link OpenSSL's libcrypto where Homebrew's links
# GnuTLS; no other difference passes. libnice's own tests of STUN messages and hashes run too.
#
# It fetches one source archive (SHA-256 checked) and leaves the library, and the list of the files that it is
# compiled from (compiled_files.py, which stops the build if a header under the GPL is among them), in
# third_party/build/libnice/. It installs nothing and changes nothing outside third_party/build/. About half a
# minute.
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
# shellcheck source=scripts/lib/log.sh
source "$REPO_ROOT/scripts/lib/log.sh"
photon_log "$@"
# shellcheck source=scripts/lib/own-library.sh
source "$REPO_ROOT/scripts/lib/own-library.sh"

VERSION="0.1.24"
TARBALL="libnice-$VERSION.tar.gz"
TARBALL_URL="https://libnice.freedesktop.org/releases/$TARBALL"
TARBALL_SHA256="cfb5e8e778534f2f5b3c6f4958a1eb057c6b95c537c0f100817a537cf5d64fcc"

OUT_DIR="$REPO_ROOT/third_party/build/libnice"
LIBRARY="libnice.10.dylib"
JOBS="${PHOTON_BUILD_JOBS:-4}"

for tool in clang meson ninja pkg-config shasum otool install_name_tool nm curl tar brew python3; do
    command -v "$tool" >/dev/null 2>&1 || fail "$tool is required and was not found"
done

PREFIX="$(brew --prefix libnice)"
OPENSSL="$(brew --prefix openssl@4)"
GNUTLS="$(brew --prefix gnutls)"
BOTTLED="$PREFIX/lib/$LIBRARY"
[[ -f "$BOTTLED" ]] || fail "Homebrew's libnice is not installed ($BOTTLED); the build is compared with it"
[[ -f "$OPENSSL/lib/pkgconfig/openssl.pc" ]] || fail "Homebrew's openssl@4 is not installed ($OPENSSL)"

own_library_source # sets archive and SRC_DIR
[[ -f "$SRC_DIR/stun/stunhmac.c" ]] || fail "unexpected layout of $TARBALL"

# In an environment of its own, so that flags or options of the caller do not get in; with the caller's PATH,
# which has meson, ninja and pkg-config. pkg-config finds GLib and what it needs in its built-in folders.
deployment_target="$(min_os "$BOTTLED")"
[[ "$deployment_target" =~ ^[0-9]+(\.[0-9]+)*$ ]] || fail "cannot read the deployment target of $BOTTLED"
in_clean_environment() {
    env -i HOME="$HOME" TMPDIR="${TMPDIR:-/tmp}" PATH="$PATH" LC_ALL=C \
        ${DEVELOPER_DIR:+DEVELOPER_DIR="$DEVELOPER_DIR"} \
        PKG_CONFIG_PATH="$(brew --prefix glib)/lib/pkgconfig:$OPENSSL/lib/pkgconfig" \
        CC=clang MACOSX_DEPLOYMENT_TARGET="$deployment_target" "$@"
}
BUILD="$SRC_DIR/_build"
log "configuring (deployment target $deployment_target)"
# Homebrew's compiler wrapper turns the -O3 of `release` into -Os. The parts that Homebrew's formula leaves to
# what is installed are off by name here; its build has none of them.
in_clean_environment meson setup "$BUILD" "$SRC_DIR" \
    --prefix="$PREFIX" --libdir=lib --buildtype=release --wrap-mode=nofallback -Doptimization=s \
    -Dgstreamer=disabled -Dcrypto-library=openssl \
    -Dgupnp=disabled -Dintrospection=disabled -Dexamples=disabled -Dtests=enabled \
    >"$SRC_DIR/setup.out" 2>&1 || { tail -20 "$SRC_DIR/setup.out" >&2; fail "meson setup failed"; }
grep -q '^#define HAVE_OPENSSL$' "$BUILD/config.h" || fail "meson did not choose OpenSSL"
log "building the library"
in_clean_environment ninja -C "$BUILD" -j"$JOBS" "nice/$LIBRARY" >"$SRC_DIR/ninja.out" 2>&1 \
    || { tail -20 "$SRC_DIR/ninja.out" >&2; fail "ninja failed"; }
built="$BUILD/nice/$LIBRARY"
[[ -f "$built" ]] || fail "the build made no $LIBRARY"
# meson leaves the folders of what it linked with in the library, and takes them out when it installs one.
folders="$(rpaths "$built")"
while IFS= read -r folder; do
    [[ -z "$folder" ]] || install_name_tool -delete_rpath "$folder" "$built" 2>>"$SRC_DIR/ninja.out" || fail "could not take $folder out of $LIBRARY"
done <<<"$folders"
in_clean_environment ninja -C "$BUILD" -t deps >"$SRC_DIR/ninja.deps" 2>/dev/null || fail "ninja has no list of what was read"
python3 -B "$REPO_ROOT/scripts/build/compiled_files.py" --archive "$archive" --build "$BUILD" \
    --ninja "$SRC_DIR/ninja.deps" --out "$SRC_DIR/compiled-files.tsv" "$SRC_DIR" || fail "see the files above"

log "running libnice's tests of STUN messages and hashes"
# Without test-bind: it reads from a socket without waiting, right after it has sent to it, and macOS delivers later.
stun_tests=()
for name in parse format conncheck hmac; do stun_tests+=("stun/tests/test-$name"); done
in_clean_environment ninja -C "$BUILD" -j"$JOBS" "${stun_tests[@]}" >"$SRC_DIR/tests.out" 2>&1 \
    || { tail -20 "$SRC_DIR/tests.out" >&2; fail "the tests were not built"; }
for name in "${stun_tests[@]}"; do
    in_clean_environment "$BUILD/$name" >>"$SRC_DIR/tests.out" 2>&1 \
        || { tail -20 "$SRC_DIR/tests.out" >&2; fail "$name failed"; }
done

# ---- compare --------------------------------------------------------------------------------
nm -u "$built" | grep -qx '___assert_rtn' || fail "the library has no assertions; Homebrew's has"
# Homebrew's, with the one library exchanged that is meant to be another.
interface "$BOTTLED" | sed "s#^links $GNUTLS/lib/libgnutls\..*#links $OPENSSL/lib/libcrypto.4.dylib#" | sort >"$SRC_DIR/interface.homebrew"
# meson writes the install name with @rpath, and the real one when it installs.
interface "$built" | sed "s#^itself: @rpath/#itself: $PREFIX/lib/#" | sort >"$SRC_DIR/interface.built"
diff "$SRC_DIR/interface.homebrew" "$SRC_DIR/interface.built" >&2 \
    || fail "the library differs from Homebrew's in more than OpenSSL for GnuTLS (above: < Homebrew's, > this one)"
own_library_keep "$built"
