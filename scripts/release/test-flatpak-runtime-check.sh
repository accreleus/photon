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
RECORD=packaging/licenses/embedded-notices.tsv
APP=files/bin/photon
CHECK=scripts/release/check-flatpak-runtime.sh
LICENCES=files/share/licenses/com.accreleus.Photon
PLUGIN=files/lib/gstreamer-1.0/libgstrsrtp.so
APP_NOTICES=$LICENCES/THIRD-PARTY-NOTICES.txt
PLUGIN_NOTICES=$LICENCES/THIRD-PARTY-NOTICES-gst-plugin-rtp.txt

mkdir "$tmp/good"
(cd "$REPO_ROOT" && tar -cf - "$MANIFEST" "$TABLE" "$NOTICES" "$RECORD" "$CHECK" scripts/release/rust_std.py \
    scripts/release/embedded_notices.py scripts/release/gstreamer_linux_notices.py) | tar -xf - -C "$tmp/good"
ln -s "$REPO_ROOT/packaging/licenses/vendor" "$tmp/good/packaging/licenses/vendor"
(
    cd "$tmp/good"
    bash "$CHECK" --expected | while read -r file; do
        mkdir -p "files/$(dirname "$file")"
        echo stand-in >"files/$file"
    done
    cp "$NOTICES" "$LICENCES/gstreamer/SOURCE-NOTICES.txt"
    # What the strings of the app and the Rust plugin name, and lists that have it.
    commit="$(sed -n 's|^embedded\trust-std\t1\.100\.1\t.*rust-lang/rust@\([0-9a-f]*\):LICENSE-MIT$|\1|p' "$RECORD")"
    printf '%s\0' "/rustc/$commit/library/core/src/fmt/mod.rs" "/rust/deps/memchr-2.8.3/src/lib.rs" \
        "/cargo/registry/25cdd57fae9f0462/gimli-0.34.0/src/read/line.rs" >"$APP"
    printf '%s\0' \
        "/tmp/cargo/registry/src/index.crates.io-1/tokio-1.2.3/src/lib.rs" \
        "/tmp/cargo/git/checkouts/gstreamer-rs-1/abc1234/gstreamer/sys/src/lib.rs" | cat "$APP" - >"$PLUGIN"
    listed() { # <notices file> <crate>...
        { printf 'release: 1.100.1\ncommit-hash: %s\n' "$commit" | python3 scripts/release/rust_std.py named
            printf '\n%s\nMIT License (MIT)\n\nUsed by:\n' "$(printf '=%.0s' {1..80})"
            printf '  - %s\n' "${@:2}"
            printf '\nCopyright (c) 2026 Someone\n'; } >"$1"
        python3 scripts/release/embedded_notices.py --apply "$RECORD" --also rust-std=1.100.1 \
            --root "${2% *}" "$1"
    }
    listed "$APP_NOTICES" "photon 1.2.3"
    listed "$PLUGIN_NOTICES" "gst-plugin-rtp 0.15.4" "tokio 1.2.3 <https://example.invalid>" "gstreamer-sys 0.25.4"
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
refuses "a module from another file inside a module" 'has "modules:", which is not allowed here' \
    "add_after '  - name: gst-plugins-bad' '    modules:
      - more.yml'"
refuses "commands of another kind" 'has "cleanup-commands:", which is not allowed here' \
    "add_after '  - name: gst-plugins-bad' '    cleanup-commands:
      - sed -i s/a/b/ gst/gst.c'"
refuses "a command that changes the sources" "module gst-plugin-rtp has a command that is not known" \
    "add_after '    build-commands:' '      - sed -i s/a/b/ net/rtp/src/lib.rs'"
refuses "the same after a known command" "module gst-plugin-rtp has a command that is not known" \
    "add_after 'cargo build --release --locked -p' '        && sed -i s/a/b/ net/rtp/src/lib.rs'"
refuses "the same in a list that is not indented" "module gstreamer has a command that is not known" \
    "sed 's/^    post-install:/    post-install:|    - sed -i s,a,b, gst.c/' $MANIFEST | tr '|' '\n' >new; mv new $MANIFEST"
refuses "an install over the sources" "has a command that is not known" \
    "add_after '    build-commands:' '      - install -Dm644 a.rs /app/../run/build/gst-plugin-rtp/net/rtp/src/lib.rs'"
# Photon's own module is known by its source, not by its name.
rename="sed 's/^  - name: gst-plugin-rtp/  - name: photon/' $MANIFEST >new; mv new $MANIFEST"
refuses "the same in another module called photon" "module photon has a command that is not known" \
    "$rename; add_after '    build-commands:' '      - sed -i s/a/b/ net/rtp/src/lib.rs'"
refuses "another module called photon" "that is not Photon's own is called photon" "$rename"
source="$(sed -n '/^      - type: git/,/^        commit: /p' "$REPO_ROOT/$MANIFEST")"
refuses "a recorded source moved into Photon's own module" "module photon has a command that is not known" \
    "sed '/^      - type: git/,/^        commit: /d' $MANIFEST >new; mv new $MANIFEST
    add_after '          - third_party/build' '$source'"
# The same YAML in forms that the check does not read.
refuses "a changing command in a module that is indented more" "a module that this check cannot read" \
    "add_after '    build-commands:' '      - sed -i s/a/b/ net/rtp/src/lib.rs'
    sed '/^  - name: gst-plugin-rtp/,/^        commit: /{s/^    /      /;s/^  - name/  -   name/;}' $MANIFEST >new
    mv new $MANIFEST"
refuses "a source in brackets on a line of its own" "a list of sources that this check cannot read" \
    "add_after 'modules:' '  - name: more
    buildsystem: simple
    sources:
      [{type: git, url: \"https://example.invalid/more.git\"}]'"
refuses "meson downloads" "lets meson use other sources" \
    "sed 's/--wrap-mode=nodownload/--wrap-mode=default/' $MANIFEST >new; mv new $MANIFEST"
refuses "meson downloads by a second option" "lets meson use other sources" \
    "add_after '      - -Dwebrtc=enabled' '      - -Dwrap_mode=forcefallback'"
refuses "a meson module that says nothing on downloads" "module gstreamer has no --wrap-mode=nodownload" \
    "drop $MANIFEST '--wrap-mode=nodownload'"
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
refuses "copied code without its notice" "no notice of gst-plugins-bad/sys/va/gstvajpegdec.c" \
    "drop $NOTICES sys/va/gstvajpegdec.c"
refuses "notices for another version" "is not made from libnice 0.1.25 as pinned" \
    "sed 's/0\.1\.24/0.1.25/g' $TABLE >new; mv new $TABLE"

# The app and the notices of its standard library.
other="$(printf 'b%.0s' {1..40})"
refuses "an app built by another compiler" "standard library of Rust commit $other, and the notices are for" \
    "printf '/rustc/$other/library/std/src/lib.rs /rust/deps/gimli-0.34.0/' >$APP"
refuses "an app that names no crate in the standard library" "no crate inside its standard library" \
    "tr '\\0' '\\n' <$APP | grep -v 'gimli\|memchr' >new; mv new $APP"
refuses "an app with a crate in a form of path that is not known" "does not know: /rust/vendor/gimli-0.99.0/src/lib.rs" \
    "printf '/rust/vendor/gimli-0.99.0/src/lib.rs' >>$APP"
refuses "app notices without the standard library" "the app's notices are not for the Rust standard library" \
    "drop $APP_NOTICES rust-std"
refuses "no app notices" "missing licence text or record: THIRD-PARTY-NOTICES.txt" "rm $APP_NOTICES"
refuses "no system file notices" "missing licence text or record: LINUX-SYSTEM-NOTICES.txt" "rm $LICENCES/LINUX-SYSTEM-NOTICES.txt"

# The Rust plugin and its notices.
refuses "a plugin built by another compiler" "standard library of Rust commit $other, and the notices are for" \
    "printf '/rustc/$other/library/std/src/lib.rs registry/src/i/tokio-1.2.3/' >$PLUGIN"
refuses "a plugin with the code of two compilers" "$other, and the notices are for" \
    "printf '/rustc/$other/library/std/src/lib.rs' >>$PLUGIN"
refuses "a plugin that names no compiler" "names no Rust compiler" "printf 'registry/src/i/tokio-1.2.3/' >$PLUGIN"
refuses "a plugin that names no crate" "names no crate" "tr -d '\\0' <$PLUGIN | sed 's|registry/src|x|' >new; mv new $PLUGIN"
refuses "another version of a crate in the standard library" "gimli 0.99.0 in its Rust standard library" \
    "printf '/cargo/registry/25cdd57fae9f0462/gimli-0.99.0/src/lib.rs' >>$PLUGIN"
refuses "the same in the other form of path" "gimli 0.99.0 in its Rust standard library" \
    "printf '/rust/deps/gimli-0.99.0/src/lib.rs' >>$PLUGIN"
refuses "a plugin that names no crate in the standard library" "no crate inside its standard library" \
    "tr '\\0' '\\n' <$PLUGIN | grep -v 'gimli\|memchr' >new; mv new $PLUGIN"
refuses "a crate in a form of path that is not known" "does not know: /rustc/x/vendor/gimli-0.34.0/src/lib.rs" \
    "printf '/rustc/x/vendor/gimli-0.34.0/src/lib.rs' >>$PLUGIN"
refuses "the same for a crate from git" "does not know: git/checkouts/evil-1/abc1234/src/lib.rs" \
    "printf 'git/checkouts/evil-1/abc1234/src/lib.rs' >>$PLUGIN"
refuses "a plugin that names no crate from git" "names no crate from git" \
    "tr '\\0' '\\n' <$PLUGIN | grep -v git/checkouts >new; mv new $PLUGIN"
refuses "a crate that is not listed" "the library has evil 0.1.0, which the list lacks" \
    "printf 'registry/src/i/evil-0.1.0/src/lib.rs' >>$PLUGIN"
refuses "a crate from git that is not listed" "the library has glib-sys, which the list lacks" \
    "printf 'git/checkouts/gtk-rs-core-1/abc1234/glib/sys/src/lib.rs' >>$PLUGIN"
refuses "notices without the standard library" "and the notices are for none" \
    "grep -v '^Rust standard library' $PLUGIN_NOTICES >new; mv new $PLUGIN_NOTICES"
refuses "notices with a part of the standard library's" "not there in full: library/backtrace/" \
    "drop $PLUGIN_NOTICES 'Copyright (c) 2014 Alex Crichton'"
refuses "notices without a crate of the standard library" "gimli 0.34.0 in its Rust standard library" \
    "drop $PLUGIN_NOTICES 'the crate gimli'"

echo "==> Flatpak runtime check: the good copy passes and $count broken ones are refused"
