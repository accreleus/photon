#!/usr/bin/env bash
# scripts/release/check-flatpak-runtime.sh: the GStreamer the Flatpak bundles is the recorded one.
#
#   scripts/release/check-flatpak-runtime.sh               the manifest against the licence table
#   scripts/release/check-flatpak-runtime.sh <files dir>   also a build (flatpak-builder's
#                                                          <build dir>/files)
#   scripts/release/check-flatpak-runtime.sh --same-as-macos [<lock.json>]
#                                                          only: the Flatpak and the macOS release lock
#                                                          name the same GStreamer and libnice
#   scripts/release/check-flatpak-runtime.sh --expected    only print the files a build must have
#
# 1. Every source in docs/licenses/gstreamer-linux-runtime.tsv is in the Flatpak manifest with the
#    same URL and SHA-256 (or git tag and commit), and every one the manifest has is in the table. A
#    patch, or a source without its pin, is refused, and so is turning GPL code on. So is, in a module of
#    those sources, a command that is not one of the known ones, which only build and install, and a
#    module inside another. Meson downloads nothing.
# 2. The notices that stand only in source files are there, for these versions, with every holder.
# 3. The build holds exactly the libraries, plugins and programs below, links included: one more would
#    ship without a record, one fewer would leave a codec or a sound path out.
# 4. The licence texts, the notices and the records are in the build. The app's notices and the Rust plugin's
#    are each for the standard library of the compiler that built it (rust_std.py), and the plugin's have
#    every crate that its library names.
#
# Self-test, on broken copies: scripts/release/test-flatpak-runtime-check.sh.
# Which plugins load in the sandbox is a different question: `photon-flatpak.sh runtime`.
set -euo pipefail

if [[ $# -gt 2 || ( $# -eq 2 && "$1" != --same-as-macos ) ]]; then
    echo "usage: $0 [<flatpak build files dir> | --expected | --same-as-macos [<lock.json>]]" >&2
    exit 2
fi
REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
MANIFEST="$REPO_ROOT/packaging/flatpak/com.accreleus.Photon.yml"
TABLE="$REPO_ROOT/docs/licenses/gstreamer-linux-runtime.tsv"
failures=0
fail() { echo "ERROR: $*" >&2; failures=$((failures + 1)); }

if [[ "${1:-}" == --same-as-macos ]]; then
    lock="${2:-$REPO_ROOT/docs/licenses/gstreamer-macos-release-lock.json}"
    linux_version() { awk -F '\t' -v p="$1" '$1 == p { print $2 }' "$TABLE"; }
    macos_version() { jq -er --arg p "$1" '.bottles[$p].version | strings' "$lock" || true; }
    # <Linux package> <formula>: gstreamer's bottle holds every GStreamer module.
    while read -r package formula; do
        linux="$(linux_version "$package")" macos="$(macos_version "$formula")"
        if [[ -z "$linux" || -z "$macos" ]]; then
            fail "no version of $package in $(basename "$TABLE"), or of $formula in $lock"
        elif [[ "$linux" != "$macos" ]]; then
            fail "$package is $linux in the Flatpak and $macos in the macOS release lock"
        fi
    done <<'PAIRS'
gstreamer gstreamer
gst-plugins-base gstreamer
gst-plugins-good gstreamer
gst-plugins-bad gstreamer
libnice libnice-gstreamer
PAIRS
    [[ "$failures" == 0 ]] || exit 1
    echo "==> the Flatpak and the macOS release lock name the same GStreamer and libnice"
    exit 0
fi

# Every entry of every `sources:` list, as "<url> <pin>" or "ERROR <what>". A source that is not an
# archive with its SHA-256, a git tag with its commit, or this repository itself is refused: the record
# says that the sources are unmodified, so there is nowhere to write down a patch.
sources="$(awk '
    function done() {
        if (type == "archive" && url != "" && sha ~ /^[0-9a-f]+$/ && length(sha) == 64) print url "\t" sha
        else if (type == "git" && url != "" && tag != "" && commit ~ /^[0-9a-f]+$/ && length(commit) == 40)
            print url "#" tag "\t" commit
        else if (type == "dir" && path == "../..") repository++
        else if (type != "") print "ERROR\t" type " source without its pin, or of a kind that is not recorded, before line " NR
        type = url = sha = tag = commit = path = ""
    }
    /^ *(#|$)/ { next }
    { match($0, /^ */); indent = RLENGTH }
    /^modules:/ { modules = 1 }
    modules && indent == 2 && $1 == "-" && $2 != "name:" { print "ERROR\ta module from another file, line " NR }
    listing && (indent < at || (indent == at && $1 != "-")) { done(); listing = 0 }
    $1 == "sources:" || $1 == "-" && $2 == "sources:" {
        if ($NF != "sources:") print "ERROR\ta list of sources that this check cannot read, line " NR
        listing = 1; at = indent + ($1 == "-" ? 2 : 0); items = ""; next
    }
    !listing { next }
    $1 == "-" && (items == "" || indent <= items) {
        done(); items = indent
        if ($2 != "type:" || NF != 3) { print "ERROR\ta source that does not begin with its type, line " NR; next }
        type = $3; next
    }
    items == "" { print "ERROR\ta list of sources that this check cannot read, line " NR }
    $1 == "url:" { url = $2 } $1 == "sha256:" { sha = $2 } $1 == "tag:" { tag = $2 }
    $1 == "commit:" { commit = $2 } $1 == "path:" { path = $2 }
    END { done(); if (repository != 1) print "ERROR\tthis repository is a source " repository + 0 " times" }
' "$MANIFEST")"
while IFS=$'\t' read -r _ what; do
    fail "$(basename "$MANIFEST"): $what"
done < <(grep '^ERROR' <<<"$sources")
pinned="$(grep -v '^ERROR' <<<"$sources" | sort)"

# The sources stay as they are: every command of every module but Photon's own, as "COMMAND <module>
# <command on one line>", or "ERROR <what>". Photon's own is the one whose only source is this repository,
# whatever it is called. A module has only the keys that this knows how to read.
commands="$(awk '
    function bad(what) { print "ERROR\t" what ", line " NR }
    function done() { if (command != "") found = found "COMMAND\t" module "\t" command "\n"; command = "" }
    function finish() {
        done()
        own = repository == 1 && others == 0
        if (!own) printf "%s", found
        if (!own && module == "photon") print "ERROR\ta module that is not Photon\047s own is called photon"
        found = ""; repository = others = 0
        if (module != "" && meson && !nodownload) print "ERROR\tmodule " module " has no --wrap-mode=nodownload"
        meson = nodownload = 0; key = ""
    }
    /^ *(#|$)/ { next }
    { match($0, /^ */); indent = RLENGTH; text = substr($0, indent + 1) }
    /^modules:/ { modules = 1; next }
    !modules { next }
    indent < 2 { bad("something after the modules"); next }
    indent == 2 {
        finish(); module = $3; count++
        if ($0 !~ /^  - name: [^ ]/) bad("a module that this check cannot read")
        next
    }
    indent == 4 && $1 != "-" {
        done(); key = $1; inline = NF > 1
        if (key !~ /^(name|buildsystem|builddir|config-opts|post-install|build-options|build-commands|sources):$/)
            bad("module " module " has \"" key "\", which is not allowed here")
        if (key == "buildsystem:") {
            meson = $2 == "meson"
            if ($2 != "meson" && $2 != "simple") bad("module " module " has the build system " $2)
        }
        if (key ~ /^(config-opts|post-install|build-commands):$/ && inline) bad("a list that this check cannot read")
        next
    }
    key == "sources:" && $1 == "-" && $2 == "type:" { if ($3 == "dir") repository++; else others++; next }
    key == "config-opts:" && text == "- --wrap-mode=nodownload" { nodownload = 1; next }
    key == "post-install:" || key == "build-commands:" {
        if ($1 == "-") { done(); command = substr(text, 3) } else command = command " " text
    }
    END { finish(); if (!count) print "ERROR\tno modules found" }
' "$MANIFEST")"
# The commands that a module of recorded sources may have. An `install` has one source and writes to /app.
# shellcheck disable=SC2016 # `$` is flatpak-builder's to expand
INSTALL='^install -Dm(644|755) ("\$FLATPAK_BUILDER_BUILDDIR/[A-Za-z0-9./_-]+"|[A-Za-z0-9./_-]+) /app/[A-Za-z0-9./_-]+$'
# shellcheck disable=SC2016
allowed_command() {
    case "$1" in
        "find /app/bin -name 'gst-*' ! -name gst-inspect-1.0 -delete") return 0 ;;
        'for text in COPYING COPYING.LGPL COPYING.MPL; do install -Dm644 "$FLATPAK_BUILDER_BUILDDIR/$text" "/app/share/licenses/com.accreleus.Photon/gstreamer/libnice-$text" || exit 1; done') return 0 ;;
        "cargo build --release --locked -p gst-plugin-rtp --lib") return 0 ;;
    esac
    [[ "$1" =~ $INSTALL && "$1" != *..* ]]
}
while IFS=$'\t' read -r kind module command; do
    if [[ "$kind" == ERROR ]]; then
        fail "$(basename "$MANIFEST"): $module"
    elif [[ "$kind" == COMMAND ]] && ! allowed_command "$command"; then
        fail "$(basename "$MANIFEST"): module $module has a command that is not known to leave its sources alone: $command"
    fi
done <<<"$commands"
# Anything else than `nodownload`, wherever it is set, lets meson fetch or choose sources that are not recorded.
if options="$(grep -nE '^[^#]*(wrap[-_]mode|force[-_]fallback)' "$MANIFEST" | grep -vE '^[0-9]+: +- --wrap-mode=nodownload$')"; then
    fail "$(basename "$MANIFEST") lets meson use other sources: $options"
fi
# Off by default; it lets in plugins that need a GPL library.
if options="$(grep -nE '^[^#]*-D([a-z-]+:)?gpl=' "$MANIFEST" | grep -v 'gpl=disabled')"; then
    fail "$(basename "$MANIFEST") turns GPL code on: $options"
fi
recorded="$(awk -F '\t' '!/^#/ && NF == 5 { print $4 "\t" $5 }' "$TABLE" | sort)"
[[ -n "$pinned" ]] || fail "no pinned sources found in $MANIFEST"
if [[ "$pinned" != "$recorded" ]]; then
    fail "the manifest and $(basename "$TABLE") do not pin the same sources:"
    diff <(echo "$recorded") <(echo "$pinned") >&2 || true
fi

version_of() { awk -F '\t' -v p="$1" '$1 == p { print $2 }' "$TABLE"; }

# What a build has, one path a line. GStreamer always builds all of its libraries; each has the name
# that is linked, the ABI's, and the file of this version (1.28.10 is 0.2810.0).
PLUGINS="app audioconvert audioresample coreelements dtls nice opus pulseaudio rsrtp rtp rtpmanager
sctp srtp svtav1 va videoconvertscale videoparsersbad videotestsrc webrtc"
LIBRARIES="adaptivedemux allocators analytics app audio badaudio base basecamerabinsrc codecparsers codecs
controller cuda fft insertbin isoff mpegts net pbutils photography play player reamer riff rtp rtsp
sctp sdp tag uridownloader va video webrtc webrtcnice"
PROGRAMS="bin/gst-inspect-1.0 bin/photon libexec/gstreamer-1.0/gst-plugin-scanner"
expected_libraries() {
    local minor micro name
    IFS=. read -r _ minor micro <<<"$(version_of gstreamer)"
    for name in $LIBRARIES; do
        printf 'lib/libgst%s-1.0.so%s\n' "$name" "" "$name" .0 "$name" ".0.$((minor * 100 + micro)).0"
    done
    printf '%s\n' lib/libgsttranscoder-1.0.so lib/libgsttranscoder-1.0.so.0 \
        lib/libnice.so lib/libnice.so.10 lib/libnice.so.10.16.0
}
expected_plugins() { for plugin in $PLUGINS; do echo "lib/gstreamer-1.0/libgst$plugin.so"; done; }
LICENCES="gstreamer/gstreamer-COPYING gstreamer/gst-plugins-base-COPYING gstreamer/gst-plugins-good-COPYING
gstreamer/gst-plugins-bad-COPYING gstreamer/usrsctp-LICENSE.md gstreamer/libnice-COPYING
gstreamer/libnice-COPYING.LGPL gstreamer/libnice-COPYING.MPL gstreamer/gst-plugin-rtp-LICENSE-MPL-2.0
gstreamer/SOURCE-NOTICES.txt gstreamer-linux.md gstreamer-linux-runtime.tsv
THIRD-PARTY-NOTICES.txt THIRD-PARTY-NOTICES-gst-plugin-rtp.txt LINUX-SYSTEM-NOTICES.txt"

# The notices that stand only in source files. gstreamer_linux_notices.py compares them with the sources
# and the build; here, that the file is for the pinned versions and has each holder. The list does not
# come from the file, so an entry that was dropped fails.
notices="$REPO_ROOT/packaging/licenses/gstreamer-linux/SOURCE-NOTICES.txt"
if [[ ! -s "$notices" ]]; then
    fail "missing ${notices#"$REPO_ROOT"/}"
else
    while IFS=$'\t' read -r package version _ url pin; do
        [[ "$package" != \#* && "$url" != *.git#* ]] || continue
        grep -qxF "    Source SHA-256: $pin" \
            < <(grep -A2 -xF "  $package $version" "$notices" | grep -A1 -xF "    Source: $url") \
            || fail "$(basename "$notices") is not made from $package $version as pinned"
    done <"$TABLE"
    while IFS='|' read -r file holder; do
        # The file is named, and its holder stands in the same section.
        awk -v file="    $file" -v holder="$holder" 'BEGIN { RS = "\n====+\n" }
            index($0 "\n", file "\n") && index($0, holder) { found = 1 } END { exit !found }' "$notices" \
            || fail "$(basename "$notices") has no notice of $file ($holder)"
    done <<'HOLDERS'
gstreamer/gst/gsturi.c|The Regents of the University of California
gstreamer/gst/gstcpuid.c|L. E. Segovia
gstreamer/gst/gstcpuid.c|Johan Mabille
gst-plugins-base/ext/opus/gstopuscommon.c|Xiph.Org Foundation
gst-plugins-base/gst-libs/gst/audio/dbesi0.c|Takuya OOURA
gst-plugins-base/gst-libs/gst/fft/kiss_fft_f32.c|Mark Borgerding
gst-plugins-base/gst-libs/gst/fft/kiss_fftr_s16.c|Mark Borgerding
gst-plugins-base/gst-libs/gst/rtsp/gstrtspconnection.c|Wim Taymans
gst-plugins-base/gst-libs/gst/sdp/gstsdpmessage.c|Wim Taymans
gst-plugins-base/gst-libs/gst/video/ext/drm_fourcc.h|Intel Corporation
gst-plugins-good/gst/rtp/dboolhuff.c|The WebM project authors
gst-plugins-bad/ext/dtls/gstdtlsagent.c|Ericsson AB
gst-plugins-bad/ext/sctp/gstsctpdec.c|Collabora Ltd.
gst-plugins-bad/ext/sctp/usrsctp/usrsctplib/netinet/sctp_output.c|Cisco Systems, Inc.
gst-plugins-bad/ext/sctp/usrsctp/usrsctplib/netinet/sctp_crc32.c|Intel Corporation
gst-plugins-bad/ext/sctp/usrsctp/usrsctplib/user_socket.c|The FreeBSD Foundation
gst-plugins-bad/ext/srtp/gstsrtpdec.c|Collabora Ltd.
gst-plugins-bad/gst-libs/gst/codecparsers/dboolhuff.c|The WebM project authors
gst-plugins-bad/gst-libs/gst/codecparsers/vp8utils.c|BSD-style license
gst-plugins-bad/gst-libs/gst/codecparsers/vp9utils.c|The WebM project authors
gst-plugins-bad/gst-libs/gst/codecs/gsth264decoder.c|The Chromium Authors
gst-plugins-bad/gst-libs/gst/codecs/gstvp9decoder.c|The Chromium Authors
gst-plugins-bad/gst-libs/gst/codecs/gstvp9statefulparser.c|The WebM project authors
gst-plugins-bad/sys/va/gstvajpegdec.c|Copyright (c) 2017 Intel Corporation
libnice/agent/pseudotcp.c|Google Inc.
libnice/stun/stuncrc32.c|Gary S. Brown
HOLDERS
    for title in "The licence that dboolhuff.c, dboolhuff.h, vp8utils.c" "The licence that dboolhuff.c and dboolhuff.h of" \
        "The licence that the KISS FFT files name" "The licence that gstcpuid.c points to"; do
        grep -qF "$title" "$notices" || fail "$(basename "$notices") lacks: $title"
    done
fi

if [[ "${1:-}" == --expected ]]; then
    { expected_libraries; expected_plugins; tr ' ' '\n' <<<"$PROGRAMS"
        for name in $LICENCES; do echo "share/licenses/com.accreleus.Photon/$name"; done; } | LC_ALL=C sort
    exit 0
fi

if [[ $# -eq 1 ]]; then
    files="${1%/}"
    [[ -d "$files/lib/gstreamer-1.0" ]] || { echo "ERROR: no lib/gstreamer-1.0 under $files" >&2; exit 1; }
    compare() { # <what> <recorded> <built>
        [[ "$2" == "$3" ]] && return
        fail "$1 (< recorded, > built):"
        diff <(echo "$2") <(echo "$3") >&2 || true
    }
    # Anything but a directory counts, so a link to a plugin somewhere else does.
    entries() { (cd "$files" && find "$@" ! -type d -print | LC_ALL=C sort); }
    compare "the build has other libraries or plugins than recorded" \
        "$({ expected_libraries; expected_plugins; } | LC_ALL=C sort)" \
        "$(entries lib -path lib/debug -prune -o)"
    compare "the build has other programs than recorded" "$(tr ' ' '\n' <<<"$PROGRAMS" | LC_ALL=C sort)" \
        "$(entries bin libexec)"
    links="$(cd "$files" && find bin libexec lib/gstreamer-1.0 -type l)"
    [[ -z "$links" ]] || fail "a program or plugin is only a link: $links"
    elsewhere="$(cd "$files" && find . -path ./lib -prune -o -name '*.so*' -print)"
    [[ -z "$elsewhere" ]] || fail "a library outside lib: $elsewhere"
    licences="$files/share/licenses/com.accreleus.Photon"
    for name in $LICENCES; do
        [[ -s "$licences/$name" ]] || fail "missing licence text or record: $name (photon-flatpak.sh notices, before the build, makes those not in gstreamer/)"
    done
    cmp -s "$notices" "$licences/gstreamer/SOURCE-NOTICES.txt" \
        || fail "the build's gstreamer/SOURCE-NOTICES.txt is not this repository's"
    # The app and the Rust plugin: the compiler and the crates that each names are those of its notices.
    python3 "$REPO_ROOT/scripts/release/rust_std.py" check \
        "$files/bin/photon" "$licences/THIRD-PARTY-NOTICES.txt" \
        || fail "the app's notices are not for the Rust standard library that is in it"
    python3 "$REPO_ROOT/scripts/release/gstreamer_linux_notices.py" rust \
        "$files/lib/gstreamer-1.0/libgstrsrtp.so" "$licences/THIRD-PARTY-NOTICES-gst-plugin-rtp.txt" \
        || fail "the Rust plugin has code that its notices do not name"
fi

[[ "$failures" == 0 ]] || exit 1
echo "==> Flatpak GStreamer runtime: $(wc -l <<<"$recorded" | tr -d ' ') sources match the record${1:+, the build has the recorded plugins and licences}"
