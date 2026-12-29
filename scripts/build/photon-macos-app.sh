#!/usr/bin/env bash
# scripts/build/photon-macos-app.sh — build Photon.app from the GPUI shell (shells/photon).
#
#   scripts/build/photon-macos-app.sh                     dev bundle (default)
#   scripts/build/photon-macos-app.sh --release           release-profile bundle
#   scripts/build/photon-macos-app.sh --features FEATURES
#   scripts/build/photon-macos-app.sh --run [-- ARGS…]    build, then exec the app with ARGS
#   scripts/build/photon-macos-app.sh --install           build, then copy it to ~/Applications
#   scripts/build/photon-macos-app.sh --print-path        print the bundle path and exit
#
# What it makes: build/photon-macos-dev/Photon.app (or build/photon-macos/Photon.app with
# --release), self-contained: the curated GStreamer runtime is staged into it by
# scripts/build/stage-gstreamer-macos.sh (every Homebrew load path rewritten to @rpath, checked
# again here by the media runtime probe), and it is signed inside-out.
#
# DEV VERSUS RELEASE
#   dev (default)  cargo profile `dev-app`: release optimisation with debug assertions on, so the
#                  bundle keeps the debug-only paths (the `.dev` Keychain services, the
#                  `PHOTON_DEV_*` sign-in, `--forget-dev-keychain`) and may carry the shell's
#                  dev/test cargo features (--features). Bundle id com.quasar.photon.gpui.dev. The
#                  patched applemedia plugin is staged by default (PHOTON_PATCHED_APPLEMEDIA=0 to
#                  use the stock one), as the retired Swift app's dev script did: without it HEVC decodes
#                  ~267 ms late (#116), and every latency reading would measure that bug.
#   --release      cargo profile `release`: none of the above, and no cargo features. Stages
#                  with PHOTON_RELEASE_STAGING=1: the runtime must be exactly the pinned one
#                  (docs/licenses/gstreamer-macos-runtime.tsv) and the SBOM is a release one.
#                  Bundle id com.quasar.photon.gpui. The patched applemedia plugin too, and a build
#                  of it that fails stops the script. Claims photon:// links, which a dev bundle does
#                  not. Hardened runtime. Not notarized: that is the release packaging step, not this
#                  script.
#
# WHOSE DATA A DEV BUNDLE USES (shells/photon/src/platform/whose_data.rs)
#   A dev bundle starts only when it is told: PHOTON_DATA=mine for the person's own servers and
#   sign-ins, or PHOTON_DATA=<folder> with PHOTON_TIME_LIMIT_S=<seconds> for a test or a script.
#   --run and --install are for a person, so they say `mine`: --run for that one start and in a
#   terminal only (without one it needs the folder, and with --release it does not run), --install in
#   the installed copy's Info.plist, which macOS hands to an app opened from the Finder or the Dock.
#   No test, script or CI job may call either (scripts/check/check-photon-starts.py). The bundle in
#   the build folder says nothing. A release bundle has none of this, and this script checks that.
#
# SIGNING IDENTITY, AND WHAT SURVIVES A REBUILD
#   The identity is, in order: $PHOTON_SIGN_IDENTITY; else the first valid Apple-issued "Apple
#   Development", "Developer ID Application" or "Apple Distribution" identity in the keychain
#   (`security find-identity -v`: chain verifies, private key present); else the self-signed
#   "Quasar Dev" identity from scripts/dev/dev-cert.sh; else ad hoc.
#
#   Measured on macOS 27 (2026-11-24): an item the app writes to the login keychain is bound to
#   the writer's partition. For a binary signed by a certificate with no Apple team ID (ad hoc or
#   "Quasar Dev") that partition is the binary's cdhash, so a rebuilt app gets -25293 on items an
#   earlier build wrote, exactly as an ad-hoc build does; the self-signed identity only makes the
#   designated requirement stable. Only an Apple-issued identity (partition `teamid:<team>`)
#   keeps Keychain items across rebuilds: with an Apple Development identity the rebuilt binary
#   read the earlier build's item (status 0). The script says which case a build is in. A Mac
#   that lists the identity but not under `-v` usually lacks Apple's WWDR G3 intermediate
#   (https://www.apple.com/certificateauthority/AppleWWDRCAG3.cer; codesign then fails with
#   errSecInternalComponent).
#
# ENVIRONMENT
#   PHOTON_SIGN_IDENTITY        signing identity (see above)
#   PHOTON_PATCHED_APPLEMEDIA   0/1, see above
#   PHOTON_APP_FEATURES         extra cargo features (comma-separated), same as --features
#   BUILD_DIR                   output directory (default build/photon-macos-dev or build/photon-macos)
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
SHELL_DIR="$REPO_ROOT/shells/photon"
# shellcheck source=scripts/lib/macos-media-probe.sh
source "$REPO_ROOT/scripts/lib/macos-media-probe.sh"
# shellcheck source=scripts/lib/macos-untouched-start.sh
source "$REPO_ROOT/scripts/lib/macos-untouched-start.sh"
# shellcheck source=scripts/lib/gstreamer-lock.sh
source "$REPO_ROOT/scripts/lib/gstreamer-lock.sh"
# shellcheck source=scripts/lib/macos-url-scheme.sh
source "$REPO_ROOT/scripts/lib/macos-url-scheme.sh"

usage() {
    sed -n '4,9p' "${BASH_SOURCE[0]}" | sed 's/^# \{0,1\}//' >&2
    exit 2
}

MODE=dev
RUN=0
INSTALL=0
PRINT_PATH=0
FEATURES="${PHOTON_APP_FEATURES:-}"
RUN_ARGS=()
while [[ $# -gt 0 ]]; do
    case "$1" in
        --release) MODE=release ;;
        --features)
            [[ $# -ge 2 ]] || usage
            FEATURES="${FEATURES:+$FEATURES,}$2"
            shift
            ;;
        --run) RUN=1 ;;
        --install) INSTALL=1 ;;
        --print-path) PRINT_PATH=1 ;;
        --)
            shift
            RUN_ARGS=("$@")
            break
            ;;
        -h | --help) usage ;;
        *)
            echo "ERROR: unknown argument: $1" >&2
            usage
            ;;
    esac
    shift
done

if [[ "$MODE" == release ]]; then
    PROFILE=release
    TARGET_SUBDIR=release
    BUNDLE_ID=com.quasar.photon.gpui
    BUILD_DIR="${BUILD_DIR:-$REPO_ROOT/build/photon-macos}"
    # Every cargo feature of the shell is a dev or test feature, so a release takes none.
    if [[ -n "$FEATURES" ]]; then
        echo "ERROR: --release takes no cargo features (got '$FEATURES')" >&2
        exit 1
    fi
    # A release stages exactly the pinned runtime and writes a release SBOM: the stager and the
    # SBOM generator refuse any drift from the pins (no dev fallbacks) when this is set.
    export PHOTON_RELEASE_STAGING=1
else
    PROFILE=dev-app
    TARGET_SUBDIR=dev-app
    BUNDLE_ID=com.quasar.photon.gpui.dev
    BUILD_DIR="${BUILD_DIR:-$REPO_ROOT/build/photon-macos-dev}"
fi
APP_BUNDLE="$BUILD_DIR/Photon.app"
EXECUTABLE="$APP_BUNDLE/Contents/MacOS/Photon"

if [[ "$PRINT_PATH" == 1 ]]; then
    echo "$APP_BUNDLE"
    exit 0
fi

# On a person's own data only that person starts it: with a terminal at both ends. Before the build,
# and before anything is started. A release build asks nobody, so there is no folder to give it.
if [[ "$RUN" == 1 && ! ( -t 0 && -t 1 ) ]] && [[ "$MODE" == release || "${PHOTON_DATA:-mine}" == mine ]]; then
    echo "ERROR: --run uses the data of the person logged in, so it needs a terminal. A test, a script" >&2
    echo "  or an agent runs a dev build, with PHOTON_DATA=<a folder made for this run> and" >&2
    echo "  PHOTON_TIME_LIMIT_S=<seconds>" >&2
    exit 2
fi

[[ "$(uname -s)" == Darwin && "$(uname -m)" == arm64 ]] \
    || { echo "ERROR: Photon.app builds on Apple Silicon macOS only" >&2; exit 1; }

# The toolchain CI pins (ci.yml RUST_TOOLCHAIN). Overridable for a machine that has another.
TOOLCHAIN="${PHOTON_RUST_TOOLCHAIN:-1.100.0}"

echo "==> photon ($PROFILE${FEATURES:+, features $FEATURES})"
cargo_args=(+"$TOOLCHAIN" build --locked --profile "$PROFILE" --bin photon)
[[ -n "$FEATURES" ]] && cargo_args+=(--features "$FEATURES")
(cd "$SHELL_DIR" && cargo "${cargo_args[@]}")
BUILT="$SHELL_DIR/target/$TARGET_SUBDIR/photon"
[[ -x "$BUILT" ]] || { echo "ERROR: cargo produced no $BUILT" >&2; exit 1; }

# The question whose data to use is a debug build's alone: a dev binary names the variable, so the
# search is known to find it, and a release binary does not.
guarded=0
LC_ALL=C grep -aq PHOTON_DATA "$BUILT" && guarded=1
if [[ "$MODE" == release && "$guarded" == 1 ]]; then
    echo "ERROR: the release binary asks whose data to use (PHOTON_DATA); a person's app must not" >&2
    exit 1
elif [[ "$MODE" == dev && "$guarded" == 0 ]]; then
    echo "ERROR: the dev binary does not ask whose data to use (PHOTON_DATA)" >&2
    exit 1
fi

VERSION="$(sed -n 's/^version = "\(.*\)"/\1/p' "$REPO_ROOT/core/Cargo.toml" | head -1)"
[[ -n "$VERSION" ]] || { echo "ERROR: no version in core/Cargo.toml" >&2; exit 1; }

# Staging rewrites load paths, which invalidates signatures until the signing step below. A
# bundle left between the two is killed at launch ("Code Signature Invalid"), so any exit before
# verification removes it.
BUNDLE_VERIFIED=0
SCRATCH="$(mktemp -d)"
INSTALLING=""
remove_unfinished_bundle() {
    rm -rf "$SCRATCH" ${INSTALLING:+"$INSTALLING"}
    if [[ "$BUNDLE_VERIFIED" != 1 && -d "$APP_BUNDLE" ]]; then
        echo "==> build did not finish; removing the unsigned $APP_BUNDLE" >&2
        rm -rf "$APP_BUNDLE"
    fi
}
trap remove_unfinished_bundle EXIT

echo "==> assemble $APP_BUNDLE"
rm -rf "$APP_BUNDLE"
mkdir -p "$APP_BUNDLE/Contents/MacOS" "$APP_BUNDLE/Contents/Resources/ThirdPartyLicenses"
cp "$BUILT" "$EXECUTABLE"
cp "$SHELL_DIR/macos/Info.plist" "$APP_BUNDLE/Contents/Info.plist"
cp "$REPO_ROOT/docs/licenses/gstreamer-macos.md" \
    "$APP_BUNDLE/Contents/Resources/ThirdPartyLicenses/GStreamer-macOS.md"
# The bundled faces (design/photon.tokens.json `font-files`; docs/licenses/fonts.md), read by
# `theme::load_fonts` from Contents/Resources/Fonts, and their SIL OFL texts.
mkdir -p "$APP_BUNDLE/Contents/Resources/Fonts"
cp "$SHELL_DIR"/resources/fonts/*.ttf "$APP_BUNDLE/Contents/Resources/Fonts/"
for licence in fonts.md Sora-OFL.txt GeistMono-OFL.txt Michroma-OFL.txt; do
    cp "$REPO_ROOT/docs/licenses/$licence" "$APP_BUNDLE/Contents/Resources/ThirdPartyLicenses/"
done
# The Rust crates' copyright notices and licence texts, which their licences require a binary
# distribution to carry. A release bundle must have them (and cargo-about refuses a crate whose
# licence is not accepted, which keeps GPL-only crates out); a dev bundle skips the step.
if [[ "$MODE" == release ]]; then
    bash "$REPO_ROOT/scripts/release/third-party-notices.sh" \
        "$APP_BUNDLE/Contents/Resources/ThirdPartyLicenses/THIRD-PARTY-NOTICES.txt"
fi
# The app icon (Info.plist CFBundleIconFile), generated by assets/branding/photon-icon/generate.py.
cp "$REPO_ROOT/assets/branding/photon-icon/Photon.icns" "$APP_BUNDLE/Contents/Resources/Photon.icns"
plist() { /usr/libexec/PlistBuddy -c "$1" "$APP_BUNDLE/Contents/Info.plist"; }
plist "Set :CFBundleIdentifier $BUNDLE_ID"
url_scheme_for "$MODE" "$APP_BUNDLE/Contents/Info.plist"
# CFBundleShortVersionString takes at most three integers, so a pre-release (0.6.0-alpha.1)
# drops its suffix there; CFBundleVersion carries the build number (BUILD_NUM, the CI run number;
# 1 for a local build, which is never uploaded).
plist "Set :CFBundleShortVersionString ${VERSION%%[-+]*}"
plist "Set :CFBundleVersion ${BUILD_NUM:-1}"
# The full version, pre-release included, under the app's own key (neither Apple key may hold it).
plist "Delete :PhotonBuildVersion" 2>/dev/null || true
plist "Add :PhotonBuildVersion string $VERSION"
for key in CFBundleShortVersionString CFBundleVersion; do
    value="$(plist "Print :$key")"
    if ! [[ "$value" =~ ^[0-9]+(\.[0-9]+){0,2}$ ]]; then
        echo "ERROR: $key '$value' is not a bundle version App Store Connect accepts" >&2
        exit 1
    fi
done
# The bundled GStreamer is Homebrew's macOS 26 (tahoe) bottles: on an older macOS the app would
# open and fail to load them, so a release bundle says so up front.
if [[ "$MODE" == release ]]; then
    plist "Set :LSMinimumSystemVersion 26.0"
fi

# The patched applemedia plugin. A dev bundle rebuilds it when it is missing or built for another
# GStreamer (the stager only uses one built for the installed version), and takes the stock plugin when
# that fails: a missing optimisation should not stop a build. A release always builds it, because one
# that is there may have older patches, and stops when that fails.
PATCHED_DIR="$REPO_ROOT/third_party/build/applemedia"
case "${PHOTON_PATCHED_APPLEMEDIA:=1}" in
    0 | 1) ;;
    *) echo "ERROR: PHOTON_PATCHED_APPLEMEDIA is 0 or 1, not '$PHOTON_PATCHED_APPLEMEDIA'" >&2; exit 2 ;;
esac
if [[ "$PHOTON_PATCHED_APPLEMEDIA" == 1 ]]; then
    installed_gst="$(PKG_CONFIG_PATH="$(brew --prefix gstreamer)/lib/pkgconfig" \
        pkg-config --modversion gstreamer-1.0 2>/dev/null || echo unknown)"
    patched_for="$(cat "$PATCHED_DIR/gstreamer-version" 2>/dev/null || true)"
    [[ -f "$PATCHED_DIR/libgstapplemedia.dylib" ]] || patched_for=""
    if [[ "$MODE" == release || "$patched_for" != "$installed_gst" ]]; then
        echo "==> patched applemedia: there is one for ${patched_for:-nothing}; building for $installed_gst"
        if ! bash "$REPO_ROOT/scripts/build/build-gstreamer-patched-macos.sh"; then
            if [[ "$MODE" == release ]]; then
                echo "ERROR: the patched applemedia build failed; a release bundle needs it" >&2
                exit 1
            fi
            echo "==> WARNING: patched applemedia build failed; staging the stock plugin" >&2
        fi
    fi
    if [[ -f "$PATCHED_DIR/libgstapplemedia.dylib" ]]; then
        export PHOTON_PATCHED_APPLEMEDIA=1
    else
        export PHOTON_PATCHED_APPLEMEDIA=0
    fi
else
    export PHOTON_PATCHED_APPLEMEDIA=0
fi

# Photon's own builds of two libraries: libnice with OpenSSL and libintl without gnulib's alloca.h
# (scripts/build/build-libnice-macos.sh, build-libintl-macos.sh; about a minute each). A release always
# builds them; a dev build when one is missing or for another version, and goes on with Homebrew's if that
# fails. The stager decides which one it takes.
for own in libnice:libnice.10.dylib:libnice libintl:libintl.8.dylib:gettext; do
    IFS=: read -r own_name own_file own_package <<<"$own"
    own_dir="$REPO_ROOT/third_party/build/$own_name"
    if [[ "$MODE" == release ]]; then
        bash "$REPO_ROOT/scripts/build/build-$own_name-macos.sh"
    elif [[ ! -f "$own_dir/$own_file" \
        || "$own_package $(cat "$own_dir/version" 2>/dev/null)" != "$(brew list --versions "$own_package")" ]]; then
        bash "$REPO_ROOT/scripts/build/build-$own_name-macos.sh" \
            || echo "==> WARNING: the $own_name build failed; staging Homebrew's" >&2
    fi
done
bash "$REPO_ROOT/scripts/build/stage-gstreamer-macos.sh" "$APP_BUNDLE"

# Signing identity (header). An Apple-issued one is taken from the *valid* identities only (`-v`:
# its chain verifies and its private key is here), and is signed with by SHA-1, because a
# certificate made on another Mac can share its name. "Quasar Dev" is self-signed, so `-v` never
# lists it; its certificate is looked up by name.
apple_identity() {
    security find-identity -v -p codesigning 2>/dev/null \
        | awk -F'"' '$2 ~ /^(Apple Development|Developer ID Application|Apple Distribution): / {
            split($1, f, " "); print f[2] "\t" $2; exit }'
}
SIGN_ID="${PHOTON_SIGN_IDENTITY:-}"
SIGN_NAME="$SIGN_ID"
APPLE_ISSUED=0
if [[ -z "$SIGN_ID" ]]; then
    found="$(apple_identity)"
    if [[ -n "$found" ]]; then
        SIGN_ID="${found%%$'\t'*}"
        SIGN_NAME="${found#*$'\t'}"
        APPLE_ISSUED=1
    fi
fi
# An override given as a SHA-1 is named from the keychain, so the Apple-issued test below sees
# the certificate's name rather than the hash.
if [[ "$SIGN_NAME" =~ ^[0-9A-Fa-f]{40}$ ]]; then
    SIGN_NAME="$(security find-identity -p codesigning 2>/dev/null \
        | awk -F'"' -v h="$(tr '[:lower:]' '[:upper:]' <<<"$SIGN_NAME")" \
            '{ split($1, f, " ") } f[2] == h { print $2; exit }')"
    SIGN_NAME="${SIGN_NAME:-$SIGN_ID}"
fi
case "$SIGN_NAME" in
    "Apple Development: "* | "Developer ID Application: "* | "Apple Distribution: "*) APPLE_ISSUED=1 ;;
esac
if [[ -z "$SIGN_ID" ]] && security find-certificate -c "Quasar Dev" >/dev/null 2>&1; then
    SIGN_ID="Quasar Dev"
    SIGN_NAME="Quasar Dev"
fi
SIGN_ID="${SIGN_ID:--}"
SIGN_NAME="${SIGN_NAME:-ad hoc}"

sign_args=(--sign "$SIGN_ID" --force)
# The hardened runtime's library validation accepts only libraries signed by the same Apple team,
# so it needs an Apple-issued identity: with ad hoc or "Quasar Dev" dyld refuses every bundled
# library ("different Team IDs"). A release bundle signed without one is left unhardened, says so,
# and could not be notarized anyway.
if [[ "$MODE" == release ]]; then
    if [[ "$APPLE_ISSUED" == 1 ]]; then
        sign_args+=(--options runtime)
    else
        echo "==> WARNING: $SIGN_NAME is not Apple-issued; no hardened runtime (not notarizable)" >&2
    fi
fi
echo "==> codesign ($SIGN_NAME)"
# codesign, failing on its status; only the "replacing existing signature" notice is dropped.
sign() {
    local out
    if ! out="$(codesign "$@" 2>&1)"; then
        echo "$out" >&2
        echo "ERROR: codesign failed: ${*: -1}" >&2
        exit 1
    fi
    grep -v 'replacing existing signature' <<<"$out" || true
}
nested_dirs=()
for dir in Frameworks PlugIns Helpers; do
    [[ -d "$APP_BUNDLE/Contents/$dir" ]] && nested_dirs+=("$APP_BUNDLE/Contents/$dir")
done
if [[ ${#nested_dirs[@]} -gt 0 ]]; then
    while IFS= read -r nested; do
        sign "${sign_args[@]}" "$nested"
    done < <(find "${nested_dirs[@]}" -type f | sort)
fi
# The bundle itself, after what is in it.
sign_bundle() {
    sign "${sign_args[@]}" --identifier "$BUNDLE_ID" \
        --entitlements "$SHELL_DIR/macos/Photon.entitlements" "$1"
    codesign --verify --deep --strict "$1"
}
sign_bundle "$APP_BUNDLE"

echo "==> media runtime probe"
photon_media_runtime_probe "$APP_BUNDLE"
# The bundle's own GStreamer, loaded by the bundled executable: every decode branch builds. In an empty
# home folder and for five minutes at most. A release bundle is told nothing about whose data to use,
# as when a person opens it, and has to start all the same.
echo "==> $EXECUTABLE --probe-media-runtime"
probe_log="$SCRATCH/probe.log"
probe_home="$SCRATCH/home"
mkdir "$probe_home"
probe_env=(-u PHOTON_DATA -u PHOTON_TIME_LIMIT_S "HOME=$probe_home")
if [[ "$MODE" == dev ]]; then
    probe_env+=("PHOTON_DATA=$probe_home" PHOTON_TIME_LIMIT_S=300)
fi
if ! env "${probe_env[@]}" /usr/bin/perl -e 'alarm shift; exec @ARGV or die' 300 \
    "$EXECUTABLE" --probe-media-runtime >"$probe_log" 2>&1; then
    sed 's/^/    /' "$probe_log" >&2
    echo "ERROR: the bundled media runtime probe failed" >&2
    exit 1
fi
grep -E '^ok:|curated plugin path|applemedia' "$probe_log" | sed 's/^/    /' || true
gstreamer_lock_probe "$REPO_ROOT/docs/licenses/gstreamer-macos-release-lock.json" "$probe_log" || exit 1
echo "==> what it answers before it touches anything"
untouched_answers "$APP_BUNDLE" "$VERSION" "$SCRATCH" || exit 1
BUNDLE_VERIFIED=1

team="$(codesign -dv "$APP_BUNDLE" 2>&1 | sed -n 's/^TeamIdentifier=//p')"
echo "==> done: $APP_BUNDLE"
codesign -d --requirements - "$APP_BUNDLE" 2>&1 | grep designated || true
if [[ -n "$team" && "$team" != "not set" ]]; then
    echo "    team $team: Keychain items survive rebuilds."
else
    echo "    no Apple team ID ($SIGN_NAME): Keychain items an earlier build wrote are unreadable"
    echo "    to this one (-25293). Use an Apple Development identity to keep them (header)."
fi

if [[ "$INSTALL" == 1 ]]; then
    installed="$HOME/Applications/Photon.app"
    mkdir -p "$HOME/Applications"
    INSTALLING="$(mktemp -d "$HOME/Applications/.photon-install.XXXXXX")"
    ditto "$APP_BUNDLE" "$INSTALLING/Photon.app"
    if [[ "$MODE" == dev ]]; then
        # Header, "Whose data". It changes the bundle's Info.plist, so the bundle is signed again.
        for entry in ":LSEnvironment dict" ":LSEnvironment:PHOTON_DATA string mine"; do
            /usr/libexec/PlistBuddy -c "Add $entry" "$INSTALLING/Photon.app/Contents/Info.plist"
        done
        sign_bundle "$INSTALLING/Photon.app"
    fi
    rm -rf "$installed"
    mv "$INSTALLING/Photon.app" "$installed"
    echo "==> installed: $installed"
fi

if [[ "$RUN" == 1 ]]; then
    remove_unfinished_bundle
    if [[ "$MODE" == dev ]]; then
        export PHOTON_DATA="${PHOTON_DATA:-mine}"
    fi
    # exec, not `open`: LaunchServices drops this shell's environment (PHOTON_DEV_*).
    exec "$EXECUTABLE" ${RUN_ARGS[@]+"${RUN_ARGS[@]}"}
fi
