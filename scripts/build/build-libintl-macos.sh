#!/usr/bin/env bash
# Build libintl.8.dylib from the pinned gettext source without gnulib's alloca.h.
#
#   scripts/build/build-libintl-macos.sh
#
# gettext compiles libintl with an <alloca.h> of its own, made from gnulib-lib/alloca.in.h, wherever the
# compiler has `alloca` built in. The header of that file names the GPL-3.0-or-later alone, though gettext
# puts libintl as a whole under the LGPL. macOS has an <alloca.h> that does the same, and with it
# (`gl_cv_rpl_alloca=no`) the file is not made. No source file is changed. compiled_files.py lists what the
# compiler read, and stops the build if a header under the GPL is among it. plural.c and plural.h are named to
# it as an exception: a parser that Bison wrote, whose header lets a larger work have terms of its own choice.
#
# Everything else is as Homebrew builds the library: the same source archive, `configure` arguments,
# optimisation level and deployment target. Only the library is built, not gettext's programs. The result is
# compared with Homebrew's library before it is kept: the same install name, versions, architecture,
# deployment target, linked libraries and exported symbols, and the same folder of translations.
#
# It fetches one source archive (SHA-256 checked) and leaves the library, and the list of the files that it is
# compiled from, in third_party/build/libintl/. It installs nothing and changes nothing outside
# third_party/build/. About a minute.
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
# shellcheck source=scripts/lib/log.sh
source "$REPO_ROOT/scripts/lib/log.sh"
photon_log "$@"
# shellcheck source=scripts/lib/own-library.sh
source "$REPO_ROOT/scripts/lib/own-library.sh"

VERSION="1.0"
TARBALL="gettext-$VERSION.tar.gz"
TARBALL_URL="https://ftpmirror.gnu.org/gnu/gettext/$TARBALL"
TARBALL_MIRROR="https://ftp.gnu.org/gnu/gettext/$TARBALL"
TARBALL_SHA256="85d99b79c981a404874c02e0342176cf75c7698e2b51fe41031cf6526d974f1a"

OUT_DIR="$REPO_ROOT/third_party/build/libintl"
LIBRARY="libintl.8.dylib"
JOBS="${PHOTON_BUILD_JOBS:-4}"

for tool in clang make shasum otool nm curl tar brew python3; do
    command -v "$tool" >/dev/null 2>&1 || fail "$tool is required and was not found"
done

PREFIX="$(brew --prefix gettext)"
BOTTLED="$PREFIX/lib/$LIBRARY"
[[ -f "$BOTTLED" ]] || fail "Homebrew's gettext is not installed ($BOTTLED); the build is compared with it"
# Built into the library: where it looks for translations. The same folder as Homebrew's.
LOCALES="$(LC_ALL=C grep -aoE '/[A-Za-z0-9@._/+-]+/share/locale' "$BOTTLED" | sort -u)"
[[ "$LOCALES" == /* && "$LOCALES" != *$'\n'* ]] || fail "cannot read the folder of translations from $BOTTLED"

own_library_source # sets archive and SRC_DIR
INTL="$SRC_DIR/gettext-runtime/intl"
[[ -f "$INTL/gnulib-lib/alloca.in.h" ]] || fail "unexpected layout of $TARBALL"

# In an environment of its own, so that flags or tools of the caller do not get in.
# `am_cv_func_iconv_works`: as Homebrew's formula sets it on this macOS and newer.
deployment_target="$(min_os "$BOTTLED")"
[[ "$deployment_target" =~ ^[0-9]+(\.[0-9]+)*$ ]] || fail "cannot read the deployment target of $BOTTLED"
in_clean_environment() {
    env -i HOME="$HOME" TMPDIR="${TMPDIR:-/tmp}" PATH=/usr/bin:/bin:/usr/sbin:/sbin LC_ALL=C \
        ${DEVELOPER_DIR:+DEVELOPER_DIR="$DEVELOPER_DIR"} \
        CONFIG_SITE=/dev/null am_cv_func_iconv_works=yes gl_cv_rpl_alloca=no \
        MACOSX_DEPLOYMENT_TARGET="$deployment_target" "$@"
}
cd "$INTL"
log "configuring (deployment target $deployment_target)"
cflags="-Os -ffile-prefix-map=$SRC_DIR=."
# With dependency tracking, which Homebrew leaves out: it makes the compiler write down what it reads.
in_clean_environment ./configure \
    --prefix="$PREFIX" --libdir="$PREFIX/lib" --localedir="$LOCALES" \
    --disable-debug --enable-dependency-tracking --disable-silent-rules \
    --with-included-gettext \
    CC=clang CFLAGS="$cflags" LDFLAGS="-Wl,-headerpad_max_install_names" \
    >configure.out 2>&1 || { tail -20 configure.out >&2; fail "configure failed"; }
grep -q '^#define HAVE_ALLOCA 1$' config.h || fail "without gnulib's alloca.h, configure does not use alloca at all"
# The makefile asks for the config.h of gettext-runtime, one folder up, which only a build of all of it makes. The
# compiler reads the one in this folder; the list of what it read has to bear that out.
: >../config.h
log "building the library"
# The rules for libintl's own files leave the dependency files out; -MD makes the compiler write them all the same.
in_clean_environment make -j"$JOBS" CFLAGS="$cflags -MD" >make.out 2>&1 || { tail -20 make.out >&2; fail "make failed"; }
[[ ! -e gnulib-lib/alloca.h ]] || fail "gnulib's alloca.h was made after all"
built="$INTL/.libs/$LIBRARY"
[[ -f "$built" ]] || fail "the build made no $LIBRARY"

python3 -B "$REPO_ROOT/scripts/build/compiled_files.py" --archive "$archive" --build "$INTL" \
    --bison-skeleton gettext-runtime/intl/plural.c --bison-skeleton gettext-runtime/intl/plural.h \
    --out "$SRC_DIR/compiled-files.tsv" "$SRC_DIR" || fail "see the files above"
! grep -qF "$(printf '\tgettext-runtime/config.h\t')" "$SRC_DIR/compiled-files.tsv" || fail "the empty config.h was read"
LC_ALL=C grep -aqF "$LOCALES" "$built" || fail "the library does not look for translations in $LOCALES"
interface "$BOTTLED" >"$SRC_DIR/interface.homebrew"
interface "$built" >"$SRC_DIR/interface.built"
diff "$SRC_DIR/interface.homebrew" "$SRC_DIR/interface.built" >&2 \
    || fail "the interface is not that of Homebrew's library (above: < Homebrew's, > this one)"
own_library_keep "$built"
