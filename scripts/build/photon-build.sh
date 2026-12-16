#!/usr/bin/env bash
# The doctor's checks read `test && ok … || need …`. SC2015 warns that `need` also runs when `ok`
# fails; `ok` is a bare printf that cannot, so the pattern is an if/else here.
# shellcheck disable=SC2015
# scripts/build/photon-build.sh — build Photon from source on macOS, Linux, tvOS or iOS.
#
#   scripts/build/photon-build.sh doctor [macos|linux|tvos|ios]   check what a build needs; installs nothing
#   scripts/build/photon-build.sh macos [--release] [--install]   Photon.app (Apple Silicon)
#   scripts/build/photon-build.sh linux [--install] [--bundle]    the Flatpak (Wayland)
#   scripts/build/photon-build.sh tvos  [--simulator] [--release] Apple TV: build, install, launch
#   scripts/build/photon-build.sh ios   [--simulator] [--release] iPhone/iPad: build, install, launch
#
# A thin front door over the scripts that do the work (each documents itself):
#   macos  scripts/build/photon-macos-app.sh. The default is a development bundle, which takes
#          whatever GStreamer Homebrew has; --release insists on the exact pinned runtime
#          (docs/licenses/gstreamer-macos-runtime.tsv) and refuses anything else. --install copies
#          the app to ~/Applications.
#   linux  packaging/flatpak/photon-flatpak.sh: build, then --install for this user, --bundle for
#          a single-file .flatpak to copy elsewhere.
#   tvos   shells/photon/apple-mobile/build.sh, signed for a paired device and installed on it
#   ios    (--install), after fetching the pinned GStreamer framework and, for tvOS, building
#          Photon's patched decoder plugin. --simulator builds for the simulator instead.
#
# Run `doctor` first: it prints the command for everything missing.
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
TOOLCHAIN=1.100.0
missing=0

usage() { sed -n '4,8p' "${BASH_SOURCE[0]}" | sed 's/^# \{0,1\}//' >&2; exit "${1:-2}"; }
ok() { printf '  ok       %s\n' "$1"; }
need() { printf '  MISSING  %s\n           fix: %s\n' "$1" "$2"; missing=$((missing + 1)); }
have() { command -v "$1" >/dev/null 2>&1; }

doctor_apple() {
    [[ "$(uname -s)" == Darwin && "$(uname -m)" == arm64 ]] \
        && ok "Apple Silicon Mac" || need "an Apple Silicon Mac" "build on one (Intel Macs are not supported)"
    if xcode-select -p 2>/dev/null | grep -q '\.app/'; then
        ok "Xcode ($(xcodebuild -version 2>/dev/null | head -1))"
    else
        need "Xcode (the full app, not only the Command Line Tools)" \
            "install Xcode from the App Store, then: sudo xcode-select -s /Applications/Xcode.app"
    fi
    have brew && ok "Homebrew" || need "Homebrew" "see https://brew.sh"
    have rustup && ok "rustup" || need "rustup" "curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh"
}

doctor_macos() {
    doctor_apple
    xcrun -sdk macosx metal --version >/dev/null 2>&1 && ok "Metal toolchain" \
        || need "Xcode's Metal toolchain (GPUI compiles shaders)" "xcodebuild -downloadComponent MetalToolchain"
    if have rustup; then
        rustup toolchain list | grep -q "^$TOOLCHAIN" && ok "Rust $TOOLCHAIN" \
            || need "Rust $TOOLCHAIN (Photon's pinned toolchain)" "rustup toolchain install $TOOLCHAIN"
    fi
    if have brew; then
        local formula
        for formula in gstreamer libnice-gstreamer pkgconf meson ninja; do
            brew list --versions "$formula" >/dev/null 2>&1 && ok "brew $formula" \
                || need "brew $formula" "brew install gstreamer libnice-gstreamer pkgconf meson ninja"
        done
    fi
    have cargo-about && ok "cargo-about (only for --release)" \
        || printf '  optional cargo-about, for --release bundles: cargo install cargo-about --locked --features cli\n'
}

doctor_mobile() {
    local platform="$1" target sim
    doctor_apple
    have xcodegen && ok "xcodegen" || need "xcodegen" "brew install xcodegen"
    if [[ "$platform" == tvos ]]; then target=aarch64-apple-tvos; sim=aarch64-apple-tvos-sim
    else target=aarch64-apple-ios; sim=aarch64-apple-ios-sim; fi
    if have rustup; then
        local installed
        installed="$(rustup +stable target list --installed 2>/dev/null || true)"
        for t in "$target" "$sim"; do
            grep -qx "$t" <<<"$installed" && ok "Rust stable target $t" \
                || need "Rust stable target $t" "rustup toolchain install stable && rustup +stable target add $target $sim"
        done
    fi
    [[ -d "$REPO_ROOT/build/tvos-deps/GStreamer.xcframework" ]] && ok "GStreamer framework (build/tvos-deps)" \
        || printf '  later    GStreamer framework: fetched on the first build (scripts/build/fetch-tvos-gstreamer.sh)\n'
    if [[ "$platform" == tvos ]]; then
        printf '  device   pair the Apple TV once: on the TV, Settings > Remotes and Devices > Remote App and\n'
        printf '           Devices; on the Mac, Xcode > Window > Devices and Simulators > Pair. Sign Xcode in to\n'
        printf '           your Apple ID (Xcode > Settings > Accounts); a free account works, its apps expire in 7 days.\n'
    else
        printf '  device   connect the iPhone by cable, Trust this computer, turn on Developer Mode, and sign\n'
        printf '           Xcode in to your Apple ID (Xcode > Settings > Accounts).\n'
    fi
}

doctor_linux() {
    [[ "$(uname -s)" == Linux ]] && ok "Linux" || need "Linux" "build the Flatpak on a Linux machine"
    if ! have flatpak; then
        need "flatpak" "install it from your distribution (apt install flatpak / dnf install flatpak)"
        return
    fi
    ok "flatpak"
    flatpak remotes --user 2>/dev/null | grep -q '^flathub' && ok "flathub remote (user)" \
        || need "the flathub remote" \
            "flatpak remote-add --user --if-not-exists flathub https://dl.flathub.org/repo/flathub.flatpakrepo"
    local ref
    for ref in org.flatpak.Builder org.freedesktop.Platform//26.08 org.freedesktop.Sdk//26.08 \
        org.freedesktop.Sdk.Extension.rust-stable//26.08; do
        flatpak info --user "$ref" >/dev/null 2>&1 && ok "$ref" \
            || need "$ref" "flatpak install --user flathub org.flatpak.Builder org.freedesktop.Platform//26.08 org.freedesktop.Sdk//26.08 org.freedesktop.Sdk.Extension.rust-stable//26.08"
    done
    [[ -n "${WAYLAND_DISPLAY:-}" ]] && ok "Wayland session" \
        || printf '  note     Photon runs in a Wayland session (the X11 video path is not built yet)\n'
}

doctor() {
    local platform="${1:-}"
    if [[ -z "$platform" ]]; then
        [[ "$(uname -s)" == Linux ]] && platform=linux || platform=macos
    fi
    echo "Photon build prerequisites: $platform"
    case "$platform" in
        macos) doctor_macos ;;
        linux) doctor_linux ;;
        tvos | ios) doctor_mobile "$platform" ;;
        *) usage ;;
    esac
    if [[ "$missing" -gt 0 ]]; then
        echo "$missing missing: run the fixes above, then this again."
        return 1
    fi
    echo "Ready: scripts/build/photon-build.sh $platform"
}

build_macos() {
    local args=() install=0
    while [[ $# -gt 0 ]]; do
        case "$1" in
            --release) args+=(--release) ;;
            --install) install=1 ;;
            *) usage ;;
        esac
        shift
    done
    bash "$REPO_ROOT/scripts/build/photon-macos-app.sh" ${args[@]+"${args[@]}"}
    local app
    app="$(bash "$REPO_ROOT/scripts/build/photon-macos-app.sh" ${args[@]+"${args[@]}"} --print-path)"
    if [[ "$install" == 1 ]]; then
        mkdir -p "$HOME/Applications"
        rm -rf "$HOME/Applications/Photon.app"
        ditto "$app" "$HOME/Applications/Photon.app"
        echo "==> installed: $HOME/Applications/Photon.app"
    else
        echo "==> built: $app (open it, or pass --install to copy it to ~/Applications)"
    fi
}

build_linux() {
    local flatpak="$REPO_ROOT/packaging/flatpak/photon-flatpak.sh" install=0 bundle=0
    while [[ $# -gt 0 ]]; do
        case "$1" in
            --install) install=1 ;;
            --bundle) bundle=1 ;;
            *) usage ;;
        esac
        shift
    done
    if have cargo-about; then
        bash "$flatpak" notices
    else
        # No stale notices from an earlier run: without cargo-about the build ships none.
        rm -rf "$REPO_ROOT/packaging/flatpak/generated"
        echo "==> note: cargo-about is not installed, so this build carries no THIRD-PARTY-NOTICES.txt" >&2
    fi
    bash "$flatpak" build
    [[ "$install" == 1 ]] && bash "$flatpak" install
    [[ "$bundle" == 1 ]] && bash "$flatpak" bundle
    if [[ "$install" == 1 ]]; then
        echo "==> run it: flatpak run com.accreleus.Photon (or from your app launcher)"
    else
        echo "==> built; pass --install to install it for this user"
    fi
}

build_mobile() {
    local platform="$1" device=1 args=()
    shift
    while [[ $# -gt 0 ]]; do
        case "$1" in
            --simulator) device=0 ;;
            --release) args+=(--release) ;;
            *) usage ;;
        esac
        shift
    done
    [[ -d "$REPO_ROOT/build/tvos-deps/GStreamer.xcframework" ]] \
        || bash "$REPO_ROOT/scripts/build/fetch-tvos-gstreamer.sh"
    # Photon's patched decoder (HEVC without a 267 ms delay) for a real Apple TV; the build uses
    # the stock one when this is absent.
    if [[ "$platform" == tvos && "$device" == 1 \
        && ! -d "$REPO_ROOT/build/tvos-deps/photon-applemedia/tvos-arm64" ]]; then
        bash "$REPO_ROOT/scripts/build/build-gstreamer-patched-tvos.sh" \
            || echo "==> WARNING: the patched decoder did not build; using the stock one" >&2
    fi
    [[ "$device" == 1 ]] && args+=(--install)
    bash "$REPO_ROOT/shells/photon/apple-mobile/build.sh" "$platform" ${args[@]+"${args[@]}"}
}

case "${1:-}" in
    doctor) shift; doctor "$@" ;;
    macos) shift; build_macos "$@" ;;
    linux) shift; build_linux "$@" ;;
    tvos | ios) build_mobile "$@" ;;
    -h | --help | help) usage 0 ;;
    *) usage ;;
esac
