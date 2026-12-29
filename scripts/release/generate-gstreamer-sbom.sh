#!/usr/bin/env bash
# Generate the file-level SBOM and the complete licence texts of Photon's staged runtime.
#
# Scope note (BLD-03): this only covers the GStreamer/libnice runtime actually staged into the
# app bundle by stage-gstreamer-macos.sh. The libwebrtc comparator ADR-0002 rejected is retired
# from the buildable tree (issue #219; snapshot at spike/libwebrtc-media-macos/) with its own
# pinned input recorded at docs/licenses/libwebrtc-macos-manifest.tsv /
# docs/licenses/libwebrtc-macos.md — wire it into this generator (or a sibling script) if that
# comparator is ever revived and ships in a bundle.
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"

# The licence, notice and authors files that a package installs. Manual pages (OpenSSL's
# NOTICEREF_new.3ssl.gz) and GStreamer's license-translations.dict only have a similar name.
licence_texts() {
    local prefix="$1"
    find -L "$prefix" -maxdepth 5 -type f \( -iname 'COPYING*' -o -iname 'LICEN[CS]E*' \
        -o -iname 'NOTICE*' -o -iname 'AUTHORS*' \) ! -path '*/share/man/*' ! -name '*.dict' | sort
}

PATCHED_ORIGIN="Photon-patched (third_party/patches/gst-plugins-bad; rebuild with scripts/build/build-gstreamer-patched-macos.sh) from Homebrew"

# Decide, for one staged plugin, whether the SBOM may call it Homebrew's. Prints the origin string.
#
# Decided by comparing the code with the bottle's rather than by trusting PHOTON_PATCHED_APPLEMEDIA:
# the artifact is what ships, so the artifact is what gets asked. Not by comparing whole files:
# staging has already rewritten the load commands of every plugin, so all of them differ.
#
# The interesting case is the bottle being absent. The code cannot be compared then, and there is
# no answer this function is entitled to guess -- so it never falls back to "Homebrew", which is
# the one claim that would be a licensing statement about a binary nobody checked. With the
# patched staging flag set, an unverifiable applemedia is recorded as patched: that is the
# conservative direction, because over-claiming a modification costs a footnote while
# under-claiming one breaks LGPL-2.1 section 2a. Otherwise it is an error, because a
# bundle whose provenance cannot be established should not get an SBOM asserting one.
# Photon patches applemedia only, so any other plugin that is not the bottle's is an error too.
plugin_origin() {
    local base="$1" path="$2" bottled status=0
    bottled="$(brew --prefix gstreamer)/lib/gstreamer-1.0/$base"

    if [[ ! -f "$bottled" ]]; then
        if [[ "$base" == libgstapplemedia.dylib && "${PHOTON_PATCHED_APPLEMEDIA:-0}" == "1" ]]; then
            echo "WARNING: no bottle at $bottled to compare $base against;" >&2
            echo "         recording it as a patched build because PHOTON_PATCHED_APPLEMEDIA=1" >&2
            printf '%s' "$PATCHED_ORIGIN"
            return 0
        fi
        echo "ERROR: no bottle at $bottled to establish the provenance of $base" >&2
        echo "       the SBOM will not claim a staged plugin is Homebrew's without checking" >&2
        return 1
    fi

    python3 -B "$SCRIPT_DIR/mach_o_same_code.py" "$path" "$bottled" || status=$?
    if [[ "$status" == 0 ]]; then
        printf 'Homebrew'
        return 0
    fi
    if [[ "$status" != 3 ]]; then
        echo "ERROR: the provenance of $base is not established" >&2
        return 1
    fi
    if [[ "$base" != libgstapplemedia.dylib ]]; then
        echo "ERROR: $base is not the plugin of the bottle, and Photon has no patch for it" >&2
        return 1
    fi
    # LGPL-2.1-or-later obliges us to say the binary is modified and to point at both the
    # modification and the means to rebuild and relink it.
    echo "==> SBOM: $base differs from the bottle; recorded as a modified build" >&2
    printf '%s' "$PATCHED_ORIGIN"
}

# The same for the libraries that Photon builds itself from their unchanged source. A release has Photon's
# build and never the bottle's.
own_library_origin() {
    local name="$1" package="$2" path="$3" base reference
    base="$(basename "$path")"
    reference="$SCRIPT_DIR/../../third_party/build/$name/$base"
    if [[ -f "$reference" ]] && python3 -B "$SCRIPT_DIR/mach_o_same_code.py" "$path" "$reference"; then
        printf '%s' "Photon's build (scripts/build/build-$name-macos.sh) of"
        return 0
    fi
    reference="$(brew --prefix "$package")/lib/$base"
    if [[ "${PHOTON_RELEASE_STAGING:-0}" != 1 && -f "$reference" ]] \
        && python3 -B "$SCRIPT_DIR/mach_o_same_code.py" "$path" "$reference"; then
        printf 'Homebrew'
        return 0
    fi
    echo "ERROR: $base is not the one that scripts/build/build-$name-macos.sh made" >&2
    return 1
}

[[ "${BASH_SOURCE[0]}" == "$0" ]] || return 0

if [[ $# -ne 1 ]]; then
    echo "usage: $0 <Photon.app>" >&2
    exit 2
fi

APP_BUNDLE="$1"
NOTICE_DIR="$APP_BUNDLE/Contents/Resources/ThirdPartyLicenses/runtime"
SBOM="$APP_BUNDLE/Contents/Resources/ThirdPartyLicenses/gstreamer-runtime.spdx.json"
MANIFEST="$(cd "$(dirname "$0")/../.." && pwd)/docs/licenses/gstreamer-macos-runtime.tsv"
LOCK="$(dirname "$MANIFEST")/gstreamer-macos-release-lock.json"
# Start empty: a text left from an earlier run could hide one that is missing now.
rm -rf "$NOTICE_DIR"
mkdir -p "$NOTICE_DIR"

# A release (package-macos.sh exports PHOTON_RELEASE_STAGING=1) must match the pinned manifest
# exactly. A dev build (photon-macos-app.sh) only needs a bundle that runs, and Homebrew moves these 15
# packages independently, so there a mismatch is a warning: the installed version is recorded, the
# SBOM says it is a dev document, and a staged file with no package mapping is left out of it.
RELEASE=0
[[ "${PHOTON_RELEASE_STAGING:-0}" == "1" ]] && RELEASE=1
dev_drift=""
drift_count=0

package_for_file() {
    case "$1" in
        libgstnice.dylib) echo libnice-gstreamer ;;
        libnice.*.dylib) echo libnice ;;
        libglib-*|libgio-*|libgmodule-*|libgobject-*) echo glib ;;
        libcrypto.*|libssl.*) echo openssl@4 ;;
        libintl.*) echo gettext ;;
        libX11*) echo libx11 ;;
        libxcb.*) echo libxcb ;;
        libXau.*) echo libxau ;;
        libXdmcp.*) echo libxdmcp ;;
        libpcre2-*) echo pcre2 ;;
        liborc-*) echo orc ;;
        libopus.*) echo opus ;;
        libsrtp2.*) echo srtp ;;
        libusrsctp.*) echo libusrsctp ;;
        libgst*|gst-plugin-scanner) echo gstreamer ;;
        *) return 1 ;;
    esac
}

metadata="$(mktemp)"
while IFS=$'\t' read -r package expected license source_url source_sha256; do
    [[ -n "$package" && "$package" != \#* ]] || continue
    if [[ -z "$expected" || -z "$license" || -z "$source_url" \
        || ! "$source_sha256" =~ ^[0-9a-f]{64}$ ]]; then
        echo "ERROR: invalid pinned runtime manifest row for $package" >&2
        exit 1
    fi
    actual="$(brew list --versions "$package" 2>/dev/null | awk '{print $2}' || true)"
    installed_as="$package"
    # A DEV build may find a versioned formula replaced by its successor (as when Homebrew moved
    # openssl@3 to openssl@4 and the bottles linked the new one). Record the successor as drift and
    # take its license text; a release still requires the pinned formula itself.
    if [[ -z "$actual" && "$RELEASE" != 1 && "$package" == *@* ]]; then
        successor="$(brew list --versions | awk -v stem="${package%@*}@" 'index($1, stem) == 1 { print $1, $2; exit }')"
        if [[ -n "$successor" ]]; then
            installed_as="${successor%% *}"
            actual="${successor##* }"
        fi
    fi
    if [[ "$actual" != "$expected" ]]; then
        if [[ "$RELEASE" == 1 || -z "$actual" ]]; then
            echo "ERROR: $package runtime is ${actual:-not installed}; Photon SBOM pins $expected" >&2
            exit 1
        fi
        dev_drift="$dev_drift$installed_as $actual (pin $package $expected); "
        drift_count=$((drift_count + 1))
    fi
    # Keyed by the pinned name (the library-to-package map uses it); a successor formula is named
    # in the version so the row cannot pass for the pinned package.
    recorded_version="$actual"
    [[ "$installed_as" == "$package" ]] || recorded_version="$actual (DEV: installed as $installed_as)"
    printf '%s\t%s\t%s\t%s\t%s\n' \
        "$package" "$recorded_version" "$license" "$source_url" "$source_sha256" >> "$metadata"

    # gettext installs the licence texts of its programs. The app has only libintl, whose texts are committed.
    [[ "$package" != gettext ]] || continue
    prefix="$(brew --prefix "$installed_as")"
    # `runtime_notices.py stage` below adds the texts a package does not install, and refuses a package
    # without any.
    while IFS= read -r license_file; do
        [[ -n "$license_file" ]] || continue
        target="$NOTICE_DIR/${package//\//_}-$(basename "$license_file")"
        if [[ -e "$target" ]]; then
            cmp -s "$license_file" "$target" && continue
            echo "ERROR: $package installs two different files named $(basename "$license_file")" >&2
            [[ "$RELEASE" == 1 ]] && exit 1
            continue
        fi
        cp "$license_file" "$target"
        chmod 644 "$target"
    done < <(licence_texts "$prefix")
done < "$MANIFEST"

if [[ "$(wc -l < "$metadata" | tr -d ' ')" != 15 ]]; then
    echo "ERROR: pinned runtime manifest must contain exactly 15 packages" >&2
    exit 1
fi

stage_args=()
[[ "$RELEASE" == 1 ]] && stage_args=(--release)
python3 -B "$SCRIPT_DIR/runtime_notices.py" stage ${stage_args[@]+"${stage_args[@]}"} \
    "$metadata" "$APP_BUNDLE"

files="$(mktemp)"
while IFS= read -r path; do
    base="$(basename "$path")"
    package="$(package_for_file "$base")" || {
        if [[ "$RELEASE" == 1 ]]; then
            echo "ERROR: staged runtime file has no SBOM package mapping: $base" >&2
            exit 1
        fi
        dev_drift="$dev_drift$base (no package mapping; left out); "
        drift_count=$((drift_count + 1))
        continue
    }
    version="$(awk -F '\t' -v package="$package" '$1 == package { print $2 }' "$metadata")"
    license="$(awk -F '\t' -v package="$package" '$1 == package { print $3 }' "$metadata")"
    relative="${path#"$APP_BUNDLE/"}"
    digest="$(shasum -a 256 "$path" | awk '{print $1}')"
    origin="Homebrew"
    if [[ "$path" == *"/PlugIns/gstreamer/"* ]]; then
        origin="$(plugin_origin "$base" "$path")" || exit 1
    elif [[ "$base" == libnice.10.dylib ]]; then
        origin="$(own_library_origin libnice libnice "$path")" || exit 1
    elif [[ "$base" == libintl.8.dylib ]]; then
        origin="$(own_library_origin libintl gettext "$path")" || exit 1
    fi
    printf '%s\t%s\t%s\t%s\t%s\t%s\n' \
        "$relative" "$digest" "$package" "$version" "$license" "$origin" >> "$files"
done < <(find \
    "$APP_BUNDLE/Contents/Frameworks" \
    "$APP_BUNDLE/Contents/PlugIns/gstreamer" \
    "$APP_BUNDLE/Contents/Helpers" \
    -type f | sort)

# Signing comes after this script and changes the files.
sbom_comment="The SHA-256 values of the files were taken before code signing."
if [[ "$drift_count" -gt 0 ]]; then
    echo "WARNING: DEV build: the staged runtime differs from the pinned manifest in $drift_count" \
        "place(s); the SBOM records what is installed and is not a release document:" >&2
    echo "         $dev_drift" >&2
    sbom_comment="$sbom_comment DEV build, not a release SBOM. Differs from docs/licenses/gstreamer-macos-runtime.tsv: $dev_drift"
fi

jq -Rn \
    --arg comment "$sbom_comment" \
    --rawfile package_rows "$metadata" \
    --rawfile file_rows "$files" \
    --slurpfile lock "$LOCK" '
    def rows($text): $text | split("\n") | map(select(length > 0) | split("\t"));
    (rows($package_rows)) as $packages |
    (rows($file_rows)) as $files |
    # Packages that are no libraries of their own, whose code is in one of the files.
    ($lock[0].built_in | del(._comment) | to_entries) as $built_in |
    {
      spdxVersion: "SPDX-2.3",
      dataLicense: "CC0-1.0",
      SPDXID: "SPDXRef-DOCUMENT",
      name: "Photon-macOS-GStreamer-runtime",
      documentNamespace: "https://github.com/accreleus/photon/sbom/gstreamer-macos-1.28.10",
      creationInfo: {creators: ["Tool: scripts/release/generate-gstreamer-sbom.sh"], comment: $comment},
      packages: ($packages | map({
        name: .[0], SPDXID: ("SPDXRef-Package-" + (.[0] | gsub("[^A-Za-z0-9.-]"; "-"))),
        versionInfo: .[1], licenseDeclared: .[2], downloadLocation: .[3],
        checksums: [{algorithm: "SHA256", checksumValue: .[4]}],
        filesAnalyzed: true
      }) + ($built_in | map({
        name: .key, SPDXID: ("SPDXRef-Package-" + .key),
        versionInfo: .value.version, licenseDeclared: .value.licence, downloadLocation: .value.url,
        checksums: [{algorithm: "SHA256", checksumValue: .value.sha256}],
        filesAnalyzed: false,
        comment: ("Not a library of its own: its code is in " + (.value.into | join(", ")) + ". " + .value.how + ".")
      }))),
      files: ($files | to_entries | map({
        fileName: .value[0], SPDXID: ("SPDXRef-File-" + ((.key + 1) | tostring)),
        checksums: [{algorithm: "SHA256", checksumValue: .value[1]}],
        licenseConcluded: .value[4], copyrightText: "NOASSERTION",
        comment: (.value[5] + " package " + .value[2] + " " + .value[3])
      })),
      relationships: ($files | to_entries | map({
        spdxElementId: ("SPDXRef-Package-" + (.value[2] | gsub("[^A-Za-z0-9.-]"; "-"))),
        relationshipType: "CONTAINS", relatedSpdxElement: ("SPDXRef-File-" + ((.key + 1) | tostring))
      }) + [$files | to_entries[] | . as $file | $built_in[]
        | select(.value.into | index($file.value[0] | split("/") | last))
        | {spdxElementId: ("SPDXRef-File-" + (($file.key + 1) | tostring)),
           relationshipType: "GENERATED_FROM", relatedSpdxElement: ("SPDXRef-Package-" + .key)}])
    }' > "$SBOM"

jq -e --slurpfile lock "$LOCK" '.packages | length == 15 + ($lock[0].built_in | del(._comment) | length)' "$SBOM" >/dev/null
jq -e '.files | length > 40' "$SBOM" >/dev/null
echo "==> generated GStreamer SPDX SBOM and installed license texts"
