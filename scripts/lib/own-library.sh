#!/usr/bin/env bash
# Sourced, not executed: what the build scripts of the libraries that Photon builds from their unchanged source
# have in common (scripts/build/build-libnice-macos.sh, build-libintl-macos.sh). The script sets REPO_ROOT,
# VERSION, TARBALL, TARBALL_URL, TARBALL_MIRROR (or nothing), TARBALL_SHA256, OUT_DIR and LIBRARY.

log() { echo "==> $*"; }
fail() { echo "ERROR: $*" >&2; exit 1; }
sha256_of() { shasum -a 256 "$1" | awk '{print $1}'; }

# What a program that links the library can see of it, one item a line.
min_os() { otool -l "$1" | awk '/cmd LC_BUILD_VERSION/ { found = 1 } found && $1 == "minos" { print $2; exit }'; }
# The folders that the loader looks in for the libraries that this one names with @rpath.
rpaths() { otool -l "$1" | awk '/cmd LC_RPATH/ { found = 1 } found && $1 == "path" { sub(/^ *path /, ""); sub(/ \(offset [0-9]+\)$/, ""); print; found = 0 }'; }
interface() {
    echo "architecture $(lipo -archs "$1")"
    echo "deployment target $(min_os "$1")"
    otool -L "$1" | sed -n '2s/^[[:space:]]*/itself: /p'
    # Without versions: they are those of the libraries that happen to be installed.
    otool -L "$1" | sed -n '3,$s/^[[:space:]]*\([^ ]*\) .*/links \1/p' | sort
    rpaths "$1" | sed 's/^/looks in /' | sort
    nm -gU "$1" | awk '{ print "exports", $2, $3 }' | sort
}

# The pinned source archive, downloaded if it is not in third_party/build/cache, and extracted fresh every time.
# Sets `archive` and `SRC_DIR`, and empties OUT_DIR, so that a failed build leaves no older library behind.
own_library_source() {
    local cache="$REPO_ROOT/third_party/build/cache"
    rm -rf "$OUT_DIR"
    mkdir -p "$cache" "$OUT_DIR"
    archive="$cache/$TARBALL"
    if [[ -f "$archive" && "$(sha256_of "$archive")" == "$TARBALL_SHA256" ]]; then
        log "using cached $TARBALL"
    else
        log "fetching $TARBALL_URL"
        curl -fsSL --max-time 300 -o "$archive.partial" "$TARBALL_URL" \
            || { [[ -n "${TARBALL_MIRROR:-}" ]] && curl -fsSL --max-time 300 -o "$archive.partial" "$TARBALL_MIRROR"; } \
            || fail "could not fetch $TARBALL"
        mv "$archive.partial" "$archive"
    fi
    [[ "$(sha256_of "$archive")" == "$TARBALL_SHA256" ]] \
        || fail "$TARBALL sha256 is $(sha256_of "$archive"), expected $TARBALL_SHA256"
    log "source sha256 verified: $TARBALL_SHA256"
    SRC_DIR="$REPO_ROOT/third_party/build/${TARBALL%.tar.*}"
    rm -rf "$SRC_DIR"
    tar -xf "$archive" -C "$REPO_ROOT/third_party/build"
}

# Keep a built library, with the list of its files that compiled_files.py left in SRC_DIR. The version file is
# for stage-gstreamer-macos.sh, which uses the library only beside the package that it was compared with.
own_library_keep() {
    cp "$1" "$OUT_DIR/$LIBRARY"
    cp "$SRC_DIR/compiled-files.tsv" "$OUT_DIR/compiled-files.tsv"
    printf '%s\n' "$VERSION" >"$OUT_DIR/version"
    log "built $OUT_DIR/$LIBRARY"
    log "library sha256 $(sha256_of "$OUT_DIR/$LIBRARY")"
    echo "    The same compiler, SDK and installed libraries give the same file again; others do not, so"
    echo "    the hash names one file. The recipe is the source and this script."
}
