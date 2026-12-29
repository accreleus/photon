#!/usr/bin/env bash
# Sourced, not executed: the pinned gst-plugins-bad source and Photon's applemedia patches.
#
# One list for every build of the patched plugin (macOS dylib, tvOS static object), so the
# platforms cannot drift apart. Each patch carries the SHA-256 it must have: a patch that changed
# under us is a patch nobody reviewed.
# shellcheck disable=SC2034  # read by the scripts that source this file

APPLEMEDIA_GST_VERSION="1.28.10"
APPLEMEDIA_TARBALL_SHA256="d1f977b31a955f2e4056bf76e4140aedb6514dd4ac6cf827677053b6778b37ae"

APPLEMEDIA_PATCHES=(
    "0001-vtdec-derive-hevc-dpb-from-sps.patch feca82528bcbe65bcdaa34286b067472410590ba7794926ad6f369a3b19ee502"
    "0002-vtdec-av1-synthesise-av1C.patch 4ea5681bfdc48bdd90c0623480b91b23bfbbfbf06d4c1b3615f7ad37ddd1f87d"
    # Local only, never for upstream: it is how the engine tells this build from a stock one.
    "0003-vtdec-mark-photon-patched-build.patch b7bb7a8dfdca84d8924dc95f824d7c9a34e9c29533230f2e6964282a78952db8"
    "0004-vtdec-av1-reorder-queue-depth.patch 55e9d06f4d3948de7503670aa532498f40340d0eaa0fa06cab8c7b480c0dddec"
    # Local only, and last: the changed files say so in their headers. It moves no line, because GStreamer's
    # log macros compile line numbers in.
    "0005-vtdec-say-that-the-files-were-modified.patch 7f336e1734ddd044d23b848ea6d6ae932853c21275cbfd4f1a6d2ecec5e7718d"
)

# Apply APPLEMEDIA_PATCHES to an extracted source tree, verifying each patch's hash first.
applemedia_apply_patches() {
    local src_dir="$1" patch_dir="$2" entry name want path got
    for entry in "${APPLEMEDIA_PATCHES[@]}"; do
        name="${entry%% *}"
        want="${entry##* }"
        path="$patch_dir/$name"
        [[ -f "$path" ]] || { echo "ERROR: patch missing: $path" >&2; return 1; }
        got="$(shasum -a 256 "$path" | awk '{print $1}')"
        [[ "$got" == "$want" ]] || { echo "ERROR: $name sha256 is $got, expected $want" >&2; return 1; }
        echo "==> applying $name ($got)"
        patch -p1 --directory="$src_dir" --input="$path" --silent \
            || { echo "ERROR: $name did not apply to $src_dir" >&2; return 1; }
    done
}
