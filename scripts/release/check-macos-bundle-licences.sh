#!/usr/bin/env bash
# scripts/release/check-macos-bundle-licences.sh — refuse a Photon.app with a native file that is not
# recorded or not allowed by its name, or without the notices that the licences require.
#
#   scripts/release/check-macos-bundle-licences.sh <Photon.app>
#
# Photon is MIT. The GStreamer runtime it bundles is mostly LGPL, with MIT, BSD, Apache and MPL parts,
# in replaceable dynamic libraries. One of the Homebrew packages it comes from also has programs and
# libraries that are GPL-only as a whole (gettext's tools, libgettextlib and libgettextsrc), which the app is
# not to have. This check:
#
#   1. requires the notices: THIRD-PARTY-NOTICES.txt (Rust crates), GStreamer-macOS.md, the SPDX
#      SBOM and its licence texts; the first of them for the Rust standard library that is in the
#      app's program (rust_std.py); and the texts complete: one for every package, none that only
#      points to a file that is not there, and the notices of the Rust plugin compared with the crates
#      and the standard library that its own strings name (runtime_notices.py). runtime_notices.py also
#      requires libnice and libintl to be Photon's builds (scripts/build/build-libnice-macos.sh,
#      build-libintl-macos.sh);
#   2. requires every native file but the app's own program to be recorded in the SBOM: all that is under
#      Contents/Frameworks, PlugIns and Helpers, and a library or program anywhere else in the app;
#   3. fails on every file and package whose licence in the SBOM is not made of the terms in `known` below,
#      joined by AND or OR: none of them is the GPL, and an empty or unknown one fails too;
#   4. allows only the GStreamer plugins that scripts/build/stage-gstreamer-macos.sh curates (its
#      `plugins=()` list, plus libnice's), and only in Contents/PlugIns/gstreamer, since a plugin's SBOM
#      licence is its whole package's expression and says nothing about the plugin; and names the known GPL
#      ones (x264, x265, a52dec, mpeg2dec, dvdread, sid, mpeg2enc, mplex, resindvd, cdio, dtsdec, faad, and
#      iqa, which is AGPL) if one ever appears;
#   5. asks each plugin for the licence that it gives itself, which has to be the LGPL, MPL, BSD, MIT or
#      Apache one (scripts/release/plugin_licences.py);
#   6. refuses the notices of the system files that only a program for Linux has
#      (packaging/flatpak/LINUX-SYSTEM-NOTICES.txt).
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
if [[ -s "$LICENCES/THIRD-PARTY-NOTICES.txt" ]]; then
    python3 "$(dirname "${BASH_SOURCE[0]}")/rust_std.py" check \
        "$APP/Contents/MacOS/Photon" "$LICENCES/THIRD-PARTY-NOTICES.txt" \
        || fail "THIRD-PARTY-NOTICES.txt is not for the Rust standard library in the app"
else
    fail "missing THIRD-PARTY-NOTICES.txt (Rust crate notices)"
fi
[[ -s "$LICENCES/GStreamer-macOS.md" ]] || fail "missing GStreamer-macOS.md (LGPL notice and relink instructions)"
[[ -s "$SBOM" ]] || { fail "missing GStreamer SBOM ($SBOM)"; exit 1; }
[[ -d "$LICENCES/runtime" ]] && [[ -n "$(ls -A "$LICENCES/runtime")" ]] \
    || fail "missing the GStreamer runtime licence texts ($LICENCES/runtime)"
python3 -B "$(dirname "${BASH_SOURCE[0]}")/runtime_notices.py" check-app "$APP" \
    || fail "the GStreamer runtime licence texts are not complete (above)"

linux_only="$(LC_ALL=C grep -rlF -e 'GCC RUNTIME LIBRARY EXCEPTION' -e 'crtstuff.c' -e 'Linux-syscall-note' "$APP/Contents/Resources" || true)"
[[ -z "$linux_only" ]] || fail "notices of the system files of a Linux program are in the app: ${linux_only//$'\n'/, }"

gpl_plugin='^libgst(x264|x265|a52dec|mpeg2dec|dvdread|sid|mpeg2enc|mplex|resindvd|cdio|dtsdec|faad|iqa)\.dylib$'
STAGE_SCRIPT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)/scripts/build/stage-gstreamer-macos.sh"
curated_plugins="$(sed -n '/^plugins=(/,/^)/p' "$STAGE_SCRIPT" | grep -oE 'libgst[a-z0-9]+\.dylib' || true)"
curated_plugins="$curated_plugins"$'\n'"libgstnice.dylib"
[[ "$(wc -l <<<"$curated_plugins")" -gt 5 ]] \
    || { echo "ERROR: could not read the curated plugin list from $STAGE_SCRIPT" >&2; exit 2; }

# fileName -> "package<TAB>licence" from the SBOM ("<origin> package <name> <version>" comments).
records="$(jq -r '.files[] | [.fileName, (.comment | capture("package (?<p>[^ ]+) ").p), .licenseConcluded] | @tsv' "$SBOM")"

# All licences of the runtime table and of the lock's built-in packages. A new one is a person's decision.
known='(LGPL-2\.0-or-later|LGPL-2\.1-or-later|MPL-1\.1|MPL-2\.0|Apache-2\.0|BSD-2-Clause|BSD-3-Clause( WITH PCRE2-exception)?|MIT|MIT-open-group|HPND|X11)'
known_licence() { [[ "$1" =~ ^$known(\ (AND|OR)\ $known)*$ ]]; }
while IFS=$'\t' read -r package licence; do
    known_licence "$licence" || fail "the SBOM has the package $package under ${licence:-no licence}, which is not one that the app may have"
done < <(jq -r '.packages[] | [.name, .licenseDeclared] | @tsv' "$SBOM")

native_files="$(python3 -B "$(dirname "${BASH_SOURCE[0]}")/runtime_notices.py" native-files "$APP")"
checked=0
while IFS= read -r path; do
    [[ -n "$path" ]] || continue
    relative="${path#"$APP/"}"
    name="$(basename "$path")"
    checked=$((checked + 1))
    [[ "$name" =~ $gpl_plugin ]] && fail "$relative is a GPL GStreamer plugin"
    # A plugin by its folder, or by its name: GStreamer's libraries end in "-1.0.0.dylib".
    if [[ "$relative" == Contents/PlugIns/* || "$name" =~ ^(lib)?gst[A-Za-z0-9_]+\.(dylib|so|a)$ ]]; then
        grep -qxF "$name" <<<"$curated_plugins" \
            || fail "$relative is not one of the curated plugins (stage-gstreamer-macos.sh)"
        [[ "$relative" == "Contents/PlugIns/gstreamer/$name" ]] \
            || fail "$relative is a plugin outside Contents/PlugIns/gstreamer"
    fi
    record="$(awk -F '\t' -v f="$relative" '$1 == f { print $2 "\t" $3; exit }' <<<"$records")"
    if [[ -z "$record" ]]; then
        fail "$relative is not recorded in the SBOM"
        continue
    fi
    package="${record%%$'\t'*}"
    licence="${record#*$'\t'}"
    known_licence "$licence" || fail "$relative comes from $package, which is ${licence:-without a licence}"
done <<<"$native_files"

[[ "$checked" -gt 0 ]] || fail "no bundled native files found; is this a staged release bundle?"
python3 -B "$(dirname "${BASH_SOURCE[0]}")/plugin_licences.py" "$APP" \
    || fail "a plugin gives itself another licence, or none (above)"

if [[ "$failures" -gt 0 ]]; then
    echo "ERROR: $failures licence problem(s) in $APP" >&2
    exit 1
fi
echo "==> licence check passed: $checked bundled native files, all recorded in the SBOM, each"
echo "    under licences that the app may have"
