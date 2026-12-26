#!/usr/bin/env bash
# scripts/release/check-macos-bundle-licences.sh — refuse a Photon.app with a native file that is not
# recorded or not allowed by its name, or without the notices that the licences require.
#
#   scripts/release/check-macos-bundle-licences.sh <Photon.app>
#
# Photon is MIT. The GStreamer runtime it bundles is mostly LGPL, with MIT, BSD, Apache and MPL parts,
# in replaceable dynamic libraries. Several of the Homebrew packages it comes from also have programs or
# libraries that are GPL-only as a whole (gnutls's libgnutls-openssl and tools, gettext's
# libgettextlib/libgettextsrc/libtextstyle, libidn2's idn2 tool), which the app is not to have. This check:
#
#   1. requires the notices: THIRD-PARTY-NOTICES.txt (Rust crates), GStreamer-macOS.md, the SPDX
#      SBOM and its licence texts, which must be complete: a text for every package, none that only
#      points to a file that is not there, and the notices of the crates in the Rust plugin, compared
#      with the crates the plugin's own strings name (scripts/release/runtime_notices.py);
#      runtime_notices.py also requires libidn2 to be the build without gl/progname.c
#      (scripts/build/build-libidn2-macos.sh);
#   2. requires every file under Contents/Frameworks, PlugIns and Helpers to be recorded in the
#      SBOM (nothing unrecorded ships);
#   3. for every file whose package carries a GPL component, requires the file to be that
#      package's LGPL (or LGPL-or-GPL dual-licensed) library by name, and fails on anything else;
#   4. allows only the GStreamer plugins scripts/build/stage-gstreamer-macos.sh curates (its
#      `plugins=()` list, plus libnice's), since a plugin's SBOM licence is its whole package's
#      expression and says nothing about the plugin; and names the known GPL ones (x264, x265,
#      a52dec, mpeg2dec, dvdread, sid, mpeg2enc, mplex, resindvd, cdio, dtsdec, faad, and iqa,
#      which is AGPL) if one ever appears.
#
# It inspects a built bundle and changes nothing.
set -euo pipefail

[[ $# -eq 1 ]] || { echo "usage: $0 <Photon.app>" >&2; exit 2; }
APP="${1%/}"
LICENCES="$APP/Contents/Resources/ThirdPartyLicenses"
SBOM="$LICENCES/gstreamer-runtime.spdx.json"
failures=0
fail() { echo "LICENCE CHECK FAILED: $*" >&2; failures=$((failures + 1)); }

[[ -d "$APP/Contents" ]] || { echo "ERROR: not an app bundle: $APP" >&2; exit 2; }

# 1. Notices.
[[ -s "$LICENCES/THIRD-PARTY-NOTICES.txt" ]] || fail "missing THIRD-PARTY-NOTICES.txt (Rust crate notices)"
[[ -s "$LICENCES/GStreamer-macOS.md" ]] || fail "missing GStreamer-macOS.md (LGPL notice and relink instructions)"
[[ -s "$SBOM" ]] || { fail "missing GStreamer SBOM ($SBOM)"; exit 1; }
[[ -d "$LICENCES/runtime" ]] && [[ -n "$(ls -A "$LICENCES/runtime")" ]] \
    || fail "missing the GStreamer runtime licence texts ($LICENCES/runtime)"
python3 "$(dirname "${BASH_SOURCE[0]}")/runtime_notices.py" check-app "$APP" \
    || fail "the GStreamer runtime licence texts are not complete (above)"

# LGPL library names allowed from packages that also contain GPL components.
lgpl_library_for() {
    local package="$1" name="$2"
    case "$package" in
        gnutls) [[ "$name" =~ ^libgnutls\.[0-9]+\.dylib$ ]] ;;
        gettext) [[ "$name" =~ ^libintl\.[0-9]+\.dylib$ ]] ;;
        libidn2) [[ "$name" =~ ^libidn2\.[0-9]+\.dylib$ ]] ;;
        gmp) [[ "$name" =~ ^libgmp\.[0-9]+\.dylib$ ]] ;;
        nettle) [[ "$name" =~ ^lib(nettle|hogweed)\.[0-9]+\.dylib$ ]] ;;
        libunistring) [[ "$name" =~ ^libunistring\.[0-9]+\.dylib$ ]] ;;
        *) return 1 ;;
    esac
}

gpl_plugin='^libgst(x264|x265|a52dec|mpeg2dec|dvdread|sid|mpeg2enc|mplex|resindvd|cdio|dtsdec|faad|iqa)\.dylib$'
STAGE_SCRIPT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)/scripts/build/stage-gstreamer-macos.sh"
curated_plugins="$(sed -n '/^plugins=(/,/^)/p' "$STAGE_SCRIPT" | grep -oE 'libgst[a-z0-9]+\.dylib' || true)"
curated_plugins="$curated_plugins"$'\n'"libgstnice.dylib"
[[ "$(wc -l <<<"$curated_plugins")" -gt 5 ]] \
    || { echo "ERROR: could not read the curated plugin list from $STAGE_SCRIPT" >&2; exit 2; }

# fileName -> "package<TAB>licence" from the SBOM ("<origin> package <name> <version>" comments).
records="$(jq -r '.files[] | [.fileName, (.comment | capture("package (?<p>[^ ]+) ").p), .licenseConcluded] | @tsv' "$SBOM")"

checked=0
while IFS= read -r path; do
    relative="${path#"$APP/"}"
    name="$(basename "$path")"
    checked=$((checked + 1))
    [[ "$name" =~ $gpl_plugin ]] && fail "$relative is a GPL GStreamer plugin"
    if [[ "$relative" == Contents/PlugIns/gstreamer/* ]] && ! grep -qx "$name" <<<"$curated_plugins"; then
        fail "$relative is not one of the curated plugins (stage-gstreamer-macos.sh)"
    fi
    record="$(awk -F '\t' -v f="$relative" '$1 == f { print $2 "\t" $3; exit }' <<<"$records")"
    if [[ -z "$record" ]]; then
        fail "$relative is not recorded in the SBOM"
        continue
    fi
    package="${record%%$'\t'*}"
    licence="${record#*$'\t'}"
    # A GPL term that is not LGPL ("GPL-3.0-only", "GPL-2.0-or-later", ...).
    if grep -Eq '(^|[^L])GPL-' <<<"$licence"; then
        lgpl_library_for "$package" "$name" \
            || fail "$relative comes from $package ($licence) and is not its LGPL library"
    fi
done < <(find "$APP/Contents/Frameworks" "$APP/Contents/PlugIns" "$APP/Contents/Helpers" \
    -type f 2>/dev/null | sort)

[[ "$checked" -gt 0 ]] || fail "no bundled native files found; is this a staged release bundle?"

if [[ "$failures" -gt 0 ]]; then
    echo "ERROR: $failures licence problem(s) in $APP" >&2
    exit 1
fi
echo "==> licence check passed: $checked bundled native files, all recorded in the SBOM; every one that is"
echo "    allowed only by its name is on the list of allowed names"
