#!/usr/bin/env bash
# scripts/release/check-flatpak-runtime.sh: the GStreamer the Flatpak bundles is the recorded one.
#
#   scripts/release/check-flatpak-runtime.sh               the manifest against the licence table
#   scripts/release/check-flatpak-runtime.sh <files dir>   also a build (flatpak-builder's
#                                                          <build dir>/files)
#   scripts/release/check-flatpak-runtime.sh --same-as-macos [<lock.json>]
#                                                          only: the Flatpak and the macOS release lock
#                                                          name the same GStreamer and libnice
#
# 1. Every source in docs/licenses/gstreamer-linux-runtime.tsv is in the Flatpak manifest with the
#    same URL and SHA-256 (or git tag and commit), and every one the manifest pins is in the table.
# 2. The build holds exactly the plugins below: one more would ship without a record, one fewer
#    would leave a codec or a sound path out. Its only programs are the app, gst-inspect-1.0 and the
#    plugin scanner.
# 3. The licence texts and the records are in the build.
#
# Which plugins load in the sandbox is a different question: `photon-flatpak.sh runtime`.
set -euo pipefail

if [[ $# -gt 2 || ( $# -eq 2 && "$1" != --same-as-macos ) ]]; then
    echo "usage: $0 [<flatpak build files dir> | --same-as-macos [<lock.json>]]" >&2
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

pinned="$(awk '$1 == "url:" { url = $2 } $1 == "sha256:" { print url "\t" $2 }
    $1 == "tag:" { url = url "#" $2 } $1 == "commit:" { print url "\t" $2 }' "$MANIFEST" | sort)"
recorded="$(awk -F '\t' '!/^#/ && NF == 5 { print $4 "\t" $5 }' "$TABLE" | sort)"
[[ -n "$pinned" ]] || fail "no pinned sources found in $MANIFEST"
if [[ "$pinned" != "$recorded" ]]; then
    fail "the manifest and $(basename "$TABLE") do not pin the same sources:"
    diff <(echo "$recorded") <(echo "$pinned") >&2 || true
fi

PLUGINS="app audioconvert audioresample coreelements dtls nice opus pulseaudio rsrtp rtp rtpmanager
sctp srtp svtav1 va videoconvertscale videoparsersbad videotestsrc webrtc"

if [[ $# -eq 1 ]]; then
    files="${1%/}"
    [[ -d "$files/lib/gstreamer-1.0" ]] || { echo "ERROR: no lib/gstreamer-1.0 under $files" >&2; exit 1; }
    expected="$(for plugin in $PLUGINS; do echo "libgst$plugin.so"; done | LC_ALL=C sort)"
    found="$(cd "$files/lib/gstreamer-1.0" && find . -type f | sed 's|^\./||' | LC_ALL=C sort)"
    if [[ "$found" != "$expected" ]]; then
        fail "lib/gstreamer-1.0 is not the recorded plugin set (< recorded, > built):"
        diff <(echo "$expected") <(echo "$found") >&2 || true
    fi
    programs="$(cd "$files" && find bin libexec -type f | LC_ALL=C sort | tr '\n' ' ')"
    [[ "$programs" == "bin/gst-inspect-1.0 bin/photon libexec/gstreamer-1.0/gst-plugin-scanner " ]] \
        || fail "the build ships other programs than recorded: $programs"
    licences="$files/share/licenses/com.accreleus.Photon"
    for name in gstreamer-COPYING gst-plugins-base-COPYING gst-plugins-good-COPYING gst-plugins-bad-COPYING \
        usrsctp-LICENSE.md libnice-COPYING libnice-COPYING.LGPL libnice-COPYING.MPL \
        gst-plugin-rtp-LICENSE-MPL-2.0; do
        [[ -s "$licences/gstreamer/$name" ]] || fail "missing licence text: gstreamer/$name"
    done
    for name in gstreamer-linux.md gstreamer-linux-runtime.tsv THIRD-PARTY-NOTICES-gst-plugin-rtp.txt; do
        [[ -s "$licences/$name" ]] || fail "missing $name (run photon-flatpak.sh notices before the build)"
    done
fi

[[ "$failures" == 0 ]] || exit 1
echo "==> Flatpak GStreamer runtime: $(wc -l <<<"$recorded" | tr -d ' ') sources match the record${1:+, the build has the recorded plugins and licences}"
