#!/usr/bin/env bash
# Stage the audited minimal GStreamer plugin set required by Photon's macOS candidate.
set -euo pipefail

# shellcheck source=scripts/lib/macos-bundle-rpath.sh
source "$(dirname "$0")/../lib/macos-bundle-rpath.sh"

run_install_name_tool() {
    install_name_tool "$@" \
        2> >(grep -v 'will invalidate the code signature' >&2 || true)
}

# Whether $2's LC_RPATH list already contains exactly $1. Shared by the relink pass (to decide
# whether -add_rpath is needed at all) and the #205 post-relink assertion (to confirm it landed),
# so those two checks cannot silently drift into checking different things.
has_rpath() {
    otool -l "$2" | awk '/cmd LC_RPATH/{getline; getline; print $2}' | grep -Fx -- "$1" >/dev/null
}

if [[ $# -ne 1 ]]; then
    echo "usage: $0 <Photon.app>" >&2
    exit 2
fi

REPO_ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
APP_BUNDLE="$1"
PLUGIN_DEST="$APP_BUNDLE/Contents/PlugIns/gstreamer"
FRAMEWORK_DEST="$APP_BUNDLE/Contents/Frameworks"
HELPER_DEST="$APP_BUNDLE/Contents/Helpers"
GST_PREFIX="$(brew --prefix gstreamer)"
NICE_PREFIX="$(brew --prefix libnice-gstreamer)"
GST_PLUGINS="$GST_PREFIX/lib/gstreamer-1.0"
NICE_PLUGIN="$NICE_PREFIX/libexec/gstreamer-1.0/libgstnice.dylib"
GST_SCANNER="$GST_PREFIX/libexec/gstreamer-1.0/gst-plugin-scanner"
EXPECTED_GSTREAMER_VERSION="1.28.10"
EXPECTED_LIBNICE_VERSION="0.1.24"

PKG_CONFIG_PATH="$GST_PREFIX/lib/pkgconfig:$(brew --prefix libnice)/lib/pkgconfig"
export PKG_CONFIG_PATH
actual_gstreamer_version="$(pkg-config --modversion gstreamer-1.0)"
actual_libnice_version="$(pkg-config --modversion nice)"
# 0 when dotted version $1 is newer than $2 (numeric per component, missing components are 0).
version_newer() {
    local IFS=.
    local -a a b
    read -r -a a <<<"$1"
    read -r -a b <<<"$2"
    local i
    for ((i = 0; i < ${#a[@]} || i < ${#b[@]}; i++)); do
        local x="${a[i]:-0}" y="${b[i]:-0}"
        x="${x%%[!0-9]*}" y="${y%%[!0-9]*}"
        ((10#${x:-0} > 10#${y:-0})) && return 0
        ((10#${x:-0} < 10#${y:-0})) && return 1
    done
    return 1
}

# Accept the installed version of a pinned dependency, or exit.
#
# The pinned version always passes. A dev build also accepts a NEWER version with the same major
# version, with a warning, so a Homebrew upgrade does not stop local work before the pin is bumped.
# A release does not: package-macos.sh sets PHOTON_RELEASE_STAGING=1, because the compliance
# record and SBOM describe the pinned versions. Returns 1 (after the warning) when a newer version
# was accepted, so the caller can react; exits on anything refused.
accept_installed_version() {
    local name="$1" actual="$2" expected="$3"
    [[ "$actual" == "$expected" ]] && return 0
    if [[ "${PHOTON_RELEASE_STAGING:-0}" != "1" && "${actual%%.*}" == "${expected%%.*}" ]] \
        && version_newer "$actual" "$expected"; then
        echo "WARNING: staging $name $actual for a DEV build; Photon pins $expected. Not for release." >&2
        return 1
    fi
    echo "ERROR: $name $actual installed; Photon pins $expected" >&2
    if [[ "${PHOTON_RELEASE_STAGING:-0}" == "1" ]]; then
        echo "       A release stages exactly the pinned version; bump the pin to ship another." >&2
    fi
    exit 1
}

accept_installed_version GStreamer "$actual_gstreamer_version" "$EXPECTED_GSTREAMER_VERSION" || true
accept_installed_version libnice "$actual_libnice_version" "$EXPECTED_LIBNICE_VERSION" || true

# The patched plugin must be loaded beside the GStreamer it was built against
# (build-gstreamer-patched-macos.sh records that version; a plugin without the record predates it
# and was built for the pin). Anything else is the header/runtime mismatch that script refuses to
# create, so fall back to the stock plugin instead.
PATCHED_APPLEMEDIA="$(dirname "$0")/../../third_party/build/applemedia/libgstapplemedia.dylib"
if [[ "${PHOTON_PATCHED_APPLEMEDIA:-0}" == "1" ]]; then
    patched_for="$(cat "$(dirname "$PATCHED_APPLEMEDIA")/gstreamer-version" 2>/dev/null || echo "$EXPECTED_GSTREAMER_VERSION")"
    if [[ "$patched_for" != "$actual_gstreamer_version" ]]; then
        echo "WARNING: the patched applemedia plugin was built for GStreamer $patched_for; staging" \
            "the stock $actual_gstreamer_version one instead (HEVC will decode ~267 ms late, no AV1)." >&2
        echo "         Rebuild it with scripts/build/build-gstreamer-patched-macos.sh" >&2
        PHOTON_PATCHED_APPLEMEDIA=0
    fi
fi

plugins=(
    libgstwebrtc.dylib
    libgstdtls.dylib
    libgstsrtp.dylib
    libgstsctp.dylib
    libgstrtpmanager.dylib
    libgstrtp.dylib
    libgstcoreelements.dylib
    libgsttypefindfunctions.dylib
    libgstvideoparsersbad.dylib
    # MED-19: rtpav1depay lives in gst-plugins-rs (`rsrtp`, MPL-2.0). It is the only AV1 RTP
    # depayloader GStreamer ships, and Quasar's encoder pays AV1 with its rsrtp twin.
    libgstrsrtp.dylib
    libgstapplemedia.dylib
    libgstapp.dylib
    libgstopus.dylib
    libgstaudioconvert.dylib
    libgstaudioresample.dylib
    libgstosxaudio.dylib
)

# One plugin may come from Photon's own patched build instead of the bottle: applemedia, whose
# vtdec holds a 16-frame reorder queue for every HEVC stream because it never reads the SPS
# (accreleus/photon#116). A release always has it, and it is said aloud, because a bundle with a
# patched plugin has LGPL obligations the stock one does not — see docs/licenses/gstreamer-macos.md. PATCHED_APPLEMEDIA
# (its path) and the version check are above.

mkdir -p "$PLUGIN_DEST" "$FRAMEWORK_DEST" "$HELPER_DEST"
for plugin in "${plugins[@]}"; do
    source_path="$GST_PLUGINS/$plugin"
    if [[ "$plugin" == "libgstapplemedia.dylib" && "${PHOTON_PATCHED_APPLEMEDIA:-0}" == "1" ]]; then
        if [[ ! -f "$PATCHED_APPLEMEDIA" ]]; then
            echo "ERROR: PHOTON_PATCHED_APPLEMEDIA=1 but no patched plugin at $PATCHED_APPLEMEDIA" >&2
            echo "       build it first: scripts/build/build-gstreamer-patched-macos.sh" >&2
            exit 1
        fi
        source_path="$PATCHED_APPLEMEDIA"
        echo "==> using PATCHED libgstapplemedia.dylib from $source_path"
        echo "    sha256 $(shasum -a 256 "$source_path" | awk '{print $1}')"
    fi
    if [[ ! -f "$source_path" ]]; then
        echo "ERROR: required GStreamer plugin missing: $source_path" >&2
        exit 1
    fi
    cp -f "$source_path" "$PLUGIN_DEST/$plugin"
done

if [[ ! -f "$NICE_PLUGIN" ]]; then
    echo "ERROR: required libnice GStreamer plugin missing: $NICE_PLUGIN" >&2
    exit 1
fi
cp -f "$NICE_PLUGIN" "$PLUGIN_DEST/libgstnice.dylib"

# Two libraries are Photon's own builds: libnice with OpenSSL instead of GnuTLS, and libintl without
# gnulib's alloca.h. Put there before the walk below, which then finds them staged and does not copy
# Homebrew's; on every run, so that a bundle staged earlier gets them too.
for own in libnice:libnice.10.dylib:libnice libintl:libintl.8.dylib:gettext; do
    IFS=: read -r own_name own_file own_package <<<"$own"
    own_library="$REPO_ROOT/third_party/build/$own_name/$own_file"
    installed="$(brew list --versions "$own_package" || true)"
    if [[ -f "$own_library" \
        && "$own_package $(cat "$(dirname "$own_library")/version" 2>/dev/null)" == "$installed" ]]; then
        cp -f "$own_library" "$FRAMEWORK_DEST/$own_file"
        echo "==> using Photon's build of $own_file"
        echo "    sha256 $(shasum -a 256 "$own_library" | awk '{print $1}')"
    elif [[ "${PHOTON_RELEASE_STAGING:-0}" == "1" ]]; then
        echo "ERROR: no build of $own_file for the installed ${installed:-(none)}" >&2
        echo "       build it first: scripts/build/build-$own_name-macos.sh" >&2
        exit 1
    else
        echo "WARNING: staging Homebrew's $own_file for a DEV build. Not for release." >&2
        echo "         Build Photon's with scripts/build/build-$own_name-macos.sh" >&2
        rm -f "$FRAMEWORK_DEST/$own_file"
    fi
done

if [[ ! -x "$GST_SCANNER" ]]; then
    echo "ERROR: required GStreamer plugin scanner missing: $GST_SCANNER" >&2
    exit 1
fi
cp -f "$GST_SCANNER" "$HELPER_DEST/gst-plugin-scanner"

# Recursively bundle every non-system Mach-O dependency used by the Rust core, the curated
# plugins, and the plugin scanner. Rewrite absolute Homebrew install names to @rpath so the app
# remains runnable on an Apple Silicon Mac without Homebrew installed.
# refactor/apple-shared-dedup: the Rust core is statically linked into Photon itself now (it
# used to be a separate libquasar_client_core.dylib, staged and rewritten as its own queue entry
# here) -- its GStreamer/GLib dependencies show up in `otool -L` on Photon directly, so the queue
# needs no separate entry for it.
queue=(
    "$APP_BUNDLE/Contents/MacOS/Photon"
    "$HELPER_DEST/gst-plugin-scanner"
)
while IFS= read -r plugin; do
    queue+=("$plugin")
done < <(find "$PLUGIN_DEST" -type f -name '*.dylib' | sort)

# #205: also seed the queue with every dylib *already* staged under Frameworks, not just the
# ones a fresh copy's dependency graph happens to (re)discover below. Before this, a dependency
# already present in Contents/Frameworks from a previous run was treated as done -- the
# `[[ ! -f "$bundled" ]]` check further down skipped it entirely, so it was never re-linked and
# never re-verified. Anything that landed there any other way -- a stale copy left over from
# before a Homebrew keg moved, or (the scenario this fix is proven against) a plugin copied in
# from the Cellar by hand without ever running install_name_tool -- kept whatever absolute
# Homebrew paths or missing rpaths it arrived with, forever silently. Seeding the queue with
# what is actually already there makes every run of this script a full repair pass over the
# bundle's real current contents, not just whatever this run's own copy step happened to touch.
#
# `queued_names` (not an associative array: macOS ships bash 3.2 as `/usr/bin/env bash`'s
# resolution, same reason scripts/release/test-package-macos-layout.sh avoids `mapfile`) tracks which
# dependency basenames are already scheduled, so the BFS below still processes each unique
# dependency exactly once rather than re-walking the same shared library's own dependencies once
# per binary that references it.
queued_names="|"
while IFS= read -r framework_dylib; do
    queue+=("$framework_dylib")
    queued_names+="$(basename "$framework_dylib")|"
done < <(find "$FRAMEWORK_DEST" -type f -name '*.dylib' | sort)

index=0
while (( index < ${#queue[@]} )); do
    binary="${queue[$index]}"
    index=$((index + 1))
    while IFS= read -r dependency; do
        case "$dependency" in
            /System/*|/usr/lib/*|@*) continue ;;
        esac
        dependency_name="$(basename "$dependency")"
        if [[ -f "$APP_BUNDLE/Contents/MacOS/$dependency_name" ]] \
            || [[ -f "$PLUGIN_DEST/$dependency_name" ]]; then
            continue
        fi
        case "$queued_names" in
            *"|$dependency_name|"*) continue ;;
        esac
        bundled="$FRAMEWORK_DEST/$dependency_name"
        # A dependency already staged from a previous run (queued via the Frameworks seed above)
        # never reaches here -- `queued_names` already matched it. Only a genuinely new
        # dependency does, and that one is required to still exist in the keg: unlike an
        # already-staged copy (which this run relinks in place regardless of whether Homebrew is
        # still installed), there is nothing to copy it from otherwise.
        if [[ ! -f "$dependency" ]]; then
            echo "ERROR: unresolved runtime dependency: $dependency (from $binary)" >&2
            exit 1
        fi
        cp "$dependency" "$bundled"
        queue+=("$bundled")
        queued_names+="$dependency_name|"
    done < <(otool -L "$binary" | tail -n +2 | awk '{print $1}')
done

for binary in "${queue[@]}"; do
    if [[ "$binary" == *.dylib ]]; then
        run_install_name_tool -id "@rpath/$(basename "$binary")" "$binary"
    fi
    while IFS= read -r dependency; do
        case "$dependency" in
            /System/*|/usr/lib/*|@*) continue ;;
        esac
        run_install_name_tool -change "$dependency" "@rpath/$(basename "$dependency")" "$binary"
    done < <(otool -L "$binary" | tail -n +2 | awk '{print $1}')

    # A bundled plugin must never search Homebrew or the build toolchain before Photon's own
    # Frameworks directory. In particular libgstnice arrives with a Homebrew LC_RPATH even after
    # all LC_LOAD_DYLIB entries have been rewritten. Remove every non-system absolute search path
    # and fail closed below if a future bottle adds another one.
    while IFS= read -r existing_rpath; do
        case "$existing_rpath" in
            /System/*|/usr/lib/*|@*) ;;
            /*) run_install_name_tool -delete_rpath "$existing_rpath" "$binary" ;;
        esac
    done < <(otool -l "$binary" | awk '/cmd LC_RPATH/{getline; getline; print $2}')

    rpath="$(expected_rpath_for_bundle_path "$APP_BUNDLE" "$binary")"
    if ! has_rpath "$rpath" "$binary"; then
        run_install_name_tool -add_rpath "$rpath" "$binary"
    fi

    if otool -l "$binary" | awk '/cmd LC_RPATH/{getline; getline; print $2}' \
        | grep -Ev '^(@|/System/|/usr/lib/)' >/dev/null; then
        echo "ERROR: staged binary retains an external LC_RPATH: $binary" >&2
        exit 1
    fi

    # #205: verify what the loop above was only ever *trying* to accomplish, rather than trusting
    # every install_name_tool call above silently did what it was asked. Two checks, both fatal:
    # a load command still pointing at a Homebrew/keg prefix (the -change loop above rewrites
    # every dependency this script knows about by name, but says nothing about one it missed --
    # e.g. a `@rpath`-relative dependency `otool -L` never surfaced as absolute in the first
    # place, or a genuinely new kind of absolute path this loop's `/System/*|/usr/lib/*|@*` skip
    # list does not yet know to leave alone), and the expected rpath actually landing.
    while IFS= read -r dependency; do
        case "$dependency" in
            /opt/homebrew/*|/usr/local/*|"$REPO_ROOT"/*)
                echo "ERROR: staged binary still references a keg/build path after relinking: $binary -> $dependency" >&2
                exit 1
                ;;
        esac
    done < <(otool -L "$binary" | tail -n +2 | awk '{print $1}')
    if ! has_rpath "$rpath" "$binary"; then
        echo "ERROR: staged binary missing its expected rpath ($rpath) after relinking: $binary" >&2
        exit 1
    fi
done

runtime_count="$(find "$FRAMEWORK_DEST" -type f -name '*.dylib' | wc -l | tr -d ' ')"
echo "==> staged ${#plugins[@]} GStreamer plugins + libnice, scanner, and $runtime_count runtime libraries"
echo "    staged GStreamer=$actual_gstreamer_version libnice=$actual_libnice_version (pins: $EXPECTED_GSTREAMER_VERSION / $EXPECTED_LIBNICE_VERSION)"
if [[ "${PHOTON_PATCHED_APPLEMEDIA:-0}" == "1" ]]; then
    echo "    applemedia is Photon's patched build (third_party/patches/gst-plugins-bad/)"
fi
bash "$(dirname "$0")/../release/generate-gstreamer-sbom.sh" "$APP_BUNDLE"
