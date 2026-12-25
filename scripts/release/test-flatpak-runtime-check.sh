#!/usr/bin/env bash
# Self-test of scripts/release/check-flatpak-runtime.sh: it passes on a copy of this repository's records
# with a stand-in build, and fails, with the right message, on each broken copy. Nothing is built.
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
tmp="$(mktemp -d "${TMPDIR:-/tmp}/photon-flatpak-check.XXXXXX")"
trap 'rm -rf "$tmp"' EXIT
fail() { echo "ERROR: $*" >&2; [[ ! -s "$tmp/out" ]] || sed 's/^/    | /' "$tmp/out" >&2; exit 1; }

MANIFEST=packaging/flatpak/com.accreleus.Photon.yml
TABLE=docs/licenses/gstreamer-linux-runtime.tsv
NOTICES=packaging/licenses/gstreamer-linux/SOURCE-NOTICES.txt
CHECK=scripts/release/check-flatpak-runtime.sh
LICENCES=files/share/licenses/com.accreleus.Photon

mkdir "$tmp/good"
(cd "$REPO_ROOT" && tar -cf - "$MANIFEST" "$TABLE" "$NOTICES" "$CHECK") | tar -xf - -C "$tmp/good"
(
    cd "$tmp/good"
    bash "$CHECK" --expected | while read -r file; do
        mkdir -p "files/$(dirname "$file")"
        echo stand-in >"files/$file"
    done
    cp "$NOTICES" "$LICENCES/gstreamer/SOURCE-NOTICES.txt"
    # Debug symbols are a separate extension, and not looked at.
    mkdir -p files/lib/debug/bin && echo stand-in >files/lib/debug/bin/photon.debug
)
check() { bash "$CHECK" files >"$tmp/out" 2>&1; }
(cd "$tmp/good" && check) || fail "the good copy was refused"

count=0
# <what> <text its message must have> <command that breaks the copy it runs in>
refuses() {
    rm -rf "$tmp/broken"
    cp -R "$tmp/good" "$tmp/broken"
    cd "$tmp/broken"
    eval "$3"
    if check; then fail "$1 passed"; fi
    grep -qF -- "$2" "$tmp/out" || fail "$1: the message does not say '$2'"
    cd "$tmp"
    count=$((count + 1))
}
# After the first line that has $1, add the lines of $2 to the manifest.
add_after() {
    # Not with -v: not every awk takes a line break there.
    AT="$1" TEXT="$2" awk '{ print } !done && index($0, ENVIRON["AT"]) { print ENVIRON["TEXT"]; done = 1 }' \
        "$MANIFEST" >new
    mv new "$MANIFEST"
}
drop() { grep -vF -- "$2" "$1" >new; mv new "$1"; } # <file> <text>: every line that has it
tag='        commit: d0857091'

# The build.
refuses "a stray library" "> lib/libevil.so.1" "echo x >files/lib/libevil.so.1"
refuses "a stray library in a directory of its own" "> lib/more/libevil.so" \
    "mkdir files/lib/more; echo x >files/lib/more/libevil.so"
refuses "a linked stray library" "> lib/libevil.so" "ln -s libnice.so.10 files/lib/libevil.so"
refuses "a library outside lib" "a library outside lib: ./share/libevil.so" "echo x >files/share/libevil.so"
refuses "another version of a library" "> lib/libnice.so.10.15.0" \
    "mv files/lib/libnice.so.10.16.0 files/lib/libnice.so.10.15.0"
refuses "a missing library" "< lib/libgstwebrtcnice-1.0.so.0" "rm files/lib/libgstwebrtcnice-1.0.so.0"
refuses "an extra plugin" "> lib/gstreamer-1.0/libgstx264.so" "echo x >files/lib/gstreamer-1.0/libgstx264.so"
refuses "a linked extra plugin" "> lib/gstreamer-1.0/libgstx264.so" \
    "ln -s /usr/lib/libgstx264.so files/lib/gstreamer-1.0/libgstx264.so"
refuses "a recorded plugin that is only a link" "only a link: lib/gstreamer-1.0/libgstva.so" \
    "ln -sf /usr/lib/libgstva.so files/lib/gstreamer-1.0/libgstva.so"
refuses "a missing plugin" "< lib/gstreamer-1.0/libgstnice.so" "rm files/lib/gstreamer-1.0/libgstnice.so"
refuses "an extra program" "> bin/stund" "echo x >files/bin/stund"
refuses "a missing licence text" "gstreamer/libnice-COPYING.MPL" "rm $LICENCES/gstreamer/libnice-COPYING.MPL"

# The manifest.
refuses "a patch" "patch source" "add_after '$tag' '      - type: patch
        path: change.patch'"
refuses "a patch in a list that is not indented" "patch source" \
    "add_after '    buildsystem: meson' '    sources:
    - type: patch
      path: change.patch'"
refuses "a patch in one line" "does not begin with its type" \
    "add_after '$tag' '      - {type: patch, path: change.patch}'"
refuses "a patch before its type" "does not begin with its type" \
    "add_after '$tag' '      - path: change.patch
        type: patch'"
refuses "a git source without its commit" "git source without its pin" "drop $MANIFEST '$tag'"
refuses "a git source with a short commit" "git source without its pin" \
    "sed 's/^\( *commit: d0857091\).*/\1/' $MANIFEST >new; mv new $MANIFEST"
refuses "an archive without its SHA-256" "archive source without its pin" "drop $MANIFEST 'sha256: cfb5e8e7'"
refuses "another archive" "do not pin the same sources" "add_after '$tag' '      - type: archive
        url: https://example.invalid/more.tar.xz
        sha256: $(printf 'a%.0s' {1..64})'"
refuses "a module from another file" "a module from another file" "add_after 'modules:' '  - more.yml'"
refuses "GPL code" "turns GPL code on" "add_after '      - -Dwebrtc=enabled' '      - -Dgpl=enabled'"
refuses "GPL code when it is there" "turns GPL code on" "add_after '      - -Dwebrtc=enabled' '      - -Dgpl=auto'"
refuses "GPL code in a subproject" "turns GPL code on" \
    "add_after '      - -Dwebrtc=enabled' '      - -Dgst-plugins-bad:gpl=enabled'"

# The notices that stand only in source files.
refuses "no notices file" "missing $NOTICES" "rm $NOTICES"
refuses "no notices file in the build" "missing licence text or record: gstreamer/SOURCE-NOTICES.txt" \
    "rm $LICENCES/gstreamer/SOURCE-NOTICES.txt"
refuses "another notices file in the build" "is not this repository's" \
    "echo more >>$LICENCES/gstreamer/SOURCE-NOTICES.txt"
refuses "a notice without its file" "no notice of libnice/agent/pseudotcp.c" "drop $NOTICES agent/pseudotcp.c"
refuses "a notice without its holder" "(Takuya OOURA)" "drop $NOTICES 'Takuya OOURA'"
refuses "a licence that a notice points to" "lacks: The licence that the KISS FFT files name" \
    "drop $NOTICES 'The licence that the KISS FFT'"
refuses "notices for another version" "is not made from libnice 0.1.25 as pinned" \
    "sed 's/0\.1\.24/0.1.25/g' $TABLE >new; mv new $TABLE"

echo "==> Flatpak runtime check: the good copy passes and $count broken ones are refused"
