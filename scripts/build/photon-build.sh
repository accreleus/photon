#!/usr/bin/env bash
# The doctor's checks read `test && ok … || need …`. SC2015 warns that `need` also runs when `ok`
# fails; `ok` is a bare printf that cannot, so the pattern is an if/else here.
# shellcheck disable=SC2015
# scripts/build/photon-build.sh — build Photon from source on macOS, Linux, tvOS, iOS or Android.
#
#   scripts/build/photon-build.sh doctor [macos|linux|tvos|ios|android]   check what a build needs; installs nothing
#   scripts/build/photon-build.sh macos [--release] [--install]   Photon.app (Apple Silicon)
#   scripts/build/photon-build.sh linux [--install] [--bundle]    the Flatpak (Wayland)
#   scripts/build/photon-build.sh tvos  [--simulator] [--release] Apple TV: build, install, launch
#   scripts/build/photon-build.sh ios   [--simulator] [--release] iPhone/iPad: build, install, launch
#   scripts/build/photon-build.sh android [--no-install | --fake-quasar | --video-probe[=codec]] [--gstreamer LIBRARY]   Android emulator: debug APK, install, launch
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
#   android  shells/photon/android, a debug APK with the fixture seeds and core's fake engine
#          (or its real one: --gstreamer), signed with the machine's debug key,
#          installed on the running emulator and launched. --no-install stops at the APK.
#          PHOTON_ANDROID_SERIAL picks one of several emulators, PHOTON_ANDROID_SEED launches
#          into a seed (library, launch, … : android/README.md). --fake-quasar launches it to be
#          used against a fake-quasar already running on this machine: it forwards the emulator's
#          127.0.0.1:47443 to it (PHOTON_FAKE_QUASAR_PORT for another port), lets the fake engine
#          play, and prints the address to type. It does not start fake-quasar.
#          --video-probe launches into the video-surface probe instead of the app: moving bars, or
#          with =codec a decoded clip (android/tests/walk-video-surface.md).
#          --gstreamer builds core's real media engine in place of the fake one, over the
#          libgstreamer_android.so named, which goes into the APK as it is. Such an APK is for this
#          machine alone until the licence check has passed on it (#374).
#
# Run `doctor` first: it prints the command for everything missing.
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
TOOLCHAIN=1.100.0
missing=0

usage() { sed -n '7,12p' "${BASH_SOURCE[0]}" | sed 's/^# \{0,1\}//' >&2; exit "${1:-2}"; }
ok() { printf '  ok       %s\n' "$1"; }
need() { printf '  MISSING  %s\n           fix: %s\n' "$1" "$2"; missing=$((missing + 1)); }
have() { command -v "$1" >/dev/null 2>&1; }

doctor_apple() {
    [[ "$(uname -s)" == Darwin && "$(uname -m)" == arm64 ]] \
        && ok "Apple Silicon Mac" || need "an Apple Silicon Mac" "build on one (Intel Macs are not supported)"
    if grep -q '\.app/' < <(xcode-select -p 2>/dev/null); then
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
        grep -q "^$TOOLCHAIN" < <(rustup toolchain list) && ok "Rust $TOOLCHAIN" \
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
    have jq && ok "jq" || need "jq" "brew install jq"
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
    grep -q '^flathub' < <(flatpak remotes --user 2>/dev/null) && ok "flathub remote (user)" \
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

# The Android SDK's packages, as `sdkmanager` names them, and the API level the library is linked
# for (the APK's minSdk). The NDK is r29, which GStreamer's Android binaries are built with. CI, Gradle and
# the scripts for the Android media library read these lines.
ANDROID_NDK=29.0.14206865
ANDROID_PLATFORM=android-35
ANDROID_BUILD_TOOLS=35.0.0
ANDROID_API=28
ANDROID_APK="shells/photon/android/gradle/app/build/outputs/apk/debug/app-debug.apk"

# The JDK's major version, or nothing.
jdk_major() {
    local java="java"
    [[ -n "${JAVA_HOME:-}" ]] && java="$JAVA_HOME/bin/java"
    "$java" -version 2>&1 | sed -n 's/^[a-z]* version "\([0-9]*\).*/\1/p' | head -1
}

# The serials of the emulators that are up (`adb` also lists devices and offline ones).
running_emulators() {
    "$ANDROID_HOME/platform-tools/adb" devices 2>/dev/null \
        | awk '$1 ~ /^emulator-/ && $2 == "device" { print $1 }'
}

doctor_android() {
    local major sdkmanager installed
    have rustup && ok "rustup" || need "rustup" "curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh"
    if have rustup; then
        grep -q "^$TOOLCHAIN" < <(rustup toolchain list) && ok "Rust $TOOLCHAIN" \
            || need "Rust $TOOLCHAIN (Photon's pinned toolchain)" "rustup toolchain install $TOOLCHAIN"
        installed="$(rustup "+$TOOLCHAIN" target list --installed 2>/dev/null || true)"
        grep -qx aarch64-linux-android <<<"$installed" && ok "Rust $TOOLCHAIN target aarch64-linux-android" \
            || need "Rust $TOOLCHAIN target aarch64-linux-android" \
                "rustup +$TOOLCHAIN target add aarch64-linux-android"
    fi
    have cargo-ndk && ok "cargo-ndk" || need "cargo-ndk" "cargo install cargo-ndk --locked"
    major="$(jdk_major || true)"
    [[ -n "$major" && "$major" -ge 17 ]] && ok "JDK $major" \
        || need "a JDK, 17 or newer" "brew install openjdk@21, then: export JAVA_HOME=\"\$(brew --prefix openjdk@21)/libexec/openjdk.jdk/Contents/Home\""
    if [[ -z "${ANDROID_HOME:-}" || ! -d "$ANDROID_HOME" ]]; then
        need "the Android SDK (ANDROID_HOME)" \
            "install the command-line tools (https://developer.android.com/studio#command-line-tools-only) into <sdk>/cmdline-tools/latest, then: export ANDROID_HOME=<sdk>"
        return
    fi
    ok "Android SDK (ANDROID_HOME)"
    sdkmanager="\"\$ANDROID_HOME/cmdline-tools/latest/bin/sdkmanager\""
    [[ -d "$ANDROID_HOME/ndk/$ANDROID_NDK" ]] && ok "NDK $ANDROID_NDK" \
        || need "NDK $ANDROID_NDK" "$sdkmanager \"ndk;$ANDROID_NDK\""
    [[ -d "$ANDROID_HOME/platforms/$ANDROID_PLATFORM" ]] && ok "SDK platform $ANDROID_PLATFORM" \
        || need "SDK platform $ANDROID_PLATFORM" "$sdkmanager \"platforms;$ANDROID_PLATFORM\""
    [[ -d "$ANDROID_HOME/build-tools/$ANDROID_BUILD_TOOLS" ]] && ok "build-tools $ANDROID_BUILD_TOOLS" \
        || need "build-tools $ANDROID_BUILD_TOOLS" "$sdkmanager \"build-tools;$ANDROID_BUILD_TOOLS\""
    if [[ ! -x "$ANDROID_HOME/platform-tools/adb" ]]; then
        need "platform-tools (adb)" "$sdkmanager platform-tools"
    elif [[ -n "$(running_emulators)" ]]; then
        ok "a running emulator ($(running_emulators | paste -sd ' ' -))"
    else
        need "a running emulator (not for --no-install)" \
            "\"\$ANDROID_HOME/emulator/emulator\" -avd <name>  (list them with -list-avds; android/README.md makes one)"
    fi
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
        android) doctor_android ;;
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

build_android() {
    local install=1 fake=0 probe="" gstreamer="" serial="${PHOTON_ANDROID_SERIAL:-}" seed="${PHOTON_ANDROID_SEED:-}"
    # scripts/dev/fake-catalogue.sh's default port.
    local port="${PHOTON_FAKE_QUASAR_PORT:-47443}"
    while [[ $# -gt 0 ]]; do
        case "$1" in
            --no-install) install=0 ;;
            --fake-quasar) fake=1 ;;
            --video-probe) probe=1 ;;
            --video-probe=codec) probe=codec ;;
            --gstreamer)
                [[ $# -ge 2 ]] || usage
                gstreamer="$2"
                shift
                ;;
            *) usage ;;
        esac
        shift
    done
    if [[ -n "$probe" && ( "$install" == 0 || "$fake" == 1 ) ]]; then
        echo "photon-build.sh: --video-probe launches the probe, not the app; drop --no-install" >&2
        echo "  and --fake-quasar" >&2
        exit 2
    fi
    if [[ -n "$gstreamer" && ( -n "$probe" || "$fake" == 1 ) ]]; then
        echo "photon-build.sh: --video-probe and --fake-quasar need the fake engine, which a build" >&2
        echo "  with --gstreamer does not have" >&2
        exit 2
    fi
    if [[ -n "$gstreamer" && ! ( -f "$gstreamer" && "${gstreamer##*/}" == libgstreamer_android.so ) ]]; then
        echo "photon-build.sh: --gstreamer names no libgstreamer_android.so: $gstreamer" >&2
        exit 2
    fi
    local packaged="$REPO_ROOT/shells/photon/android/gradle/app/build/rust/jniLibs/arm64-v8a/libgstreamer_android.so"
    if [[ -n "$gstreamer" && "$gstreamer" -ef "$packaged" ]]; then
        echo "photon-build.sh: --gstreamer names the copy an earlier build left for the APK, which this" >&2
        echo "  build replaces; name the library that was built: $gstreamer" >&2
        exit 2
    fi
    if [[ "$fake" == 1 && ( "$install" == 0 || -n "$seed" ) ]]; then
        echo "photon-build.sh: --fake-quasar launches the app without a seed; drop --no-install" >&2
        echo "  and PHOTON_ANDROID_SEED" >&2
        exit 2
    fi
    if [[ "$fake" == 1 && ! ( "$port" =~ ^[1-9][0-9]{0,4}$ && "$port" -le 65535 ) ]]; then
        echo "photon-build.sh: PHOTON_FAKE_QUASAR_PORT is not a port (1 to 65535): $port" >&2
        exit 2
    fi
    [[ -d "${ANDROID_HOME:-}/ndk/$ANDROID_NDK" ]] || {
        echo "photon-build.sh: ANDROID_HOME has no NDK $ANDROID_NDK (run: photon-build.sh doctor android)" >&2
        exit 1
    }
    if [[ "$install" == 1 && ! -x "$ANDROID_HOME/platform-tools/adb" ]]; then
        echo "photon-build.sh: ANDROID_HOME has no platform-tools/adb; install it" >&2
        echo "  (run: photon-build.sh doctor android), or pass --no-install" >&2
        exit 1
    fi
    # Which emulator, before the long build rather than after it.
    if [[ "$install" == 1 && -z "$serial" ]]; then
        serial="$(running_emulators)"
        if [[ -z "$serial" ]]; then
            echo "photon-build.sh: no emulator is running; start one, or pass --no-install" >&2
            exit 1
        elif [[ "$serial" == *$'\n'* ]]; then
            echo "photon-build.sh: several emulators are running; set PHOTON_ANDROID_SERIAL to one of:" >&2
            echo "$serial" >&2
            exit 1
        fi
    fi
    # Incremental caches roughly double a debug target directory; export CARGO_INCREMENTAL=1 to
    # keep them.
    : "${CARGO_INCREMENTAL:=0}"
    export CARGO_INCREMENTAL ANDROID_NDK_HOME="$ANDROID_HOME/ndk/$ANDROID_NDK"
    local gradle="$REPO_ROOT/shells/photon/android/gradle"
    # A debug build of wgpu names its Vulkan objects, and the emulator's driver crashed in that call
    # (vkSetDebugUtilsObjectNameEXT). A release build names none.
    local unnamed='profile.dev.package."sotf-wgpu-types".debug-assertions=false'
    local features=seed,fake-engine
    # None from an earlier build in an APK without the engine. And not the app's own: cargo-ndk copies the
    # one that cargo built only if it is newer than what lies there, so after a build with other features
    # an older one of the right kind would be left out.
    local library="${packaged%/*}/libphoton_android.so"
    rm -f "$packaged" "$library"
    if [[ -n "$gstreamer" ]]; then
        features=seed,gstreamer
        gstreamer="$(cd "$(dirname "$gstreamer")" && pwd)/libgstreamer_android.so"
        # shellcheck source=scripts/lib/android-gstreamer-env.sh
        . "$REPO_ROOT/scripts/lib/android-gstreamer-env.sh"
        android_gstreamer_env "$(dirname "$gstreamer")"
    fi
    (cd "$REPO_ROOT/shells/photon" && cargo "+$TOOLCHAIN" ndk -t arm64-v8a -P "$ANDROID_API" \
        -o "$gradle/app/build/rust/jniLibs" build --locked -p photon-android --features "$features" \
        --config "$unnamed")
    if [[ -n "$gstreamer" ]]; then
        cp "$gstreamer" "$packaged"
    fi
    # The vendored UI crates' licence texts, an asset of the APK (app/build.gradle.kts).
    local licences="$REPO_ROOT/scripts/release/mobile_backend_licences.py"
    python3 "$licences" write android "$gradle/app/build/licences"
    # Gradle builds over an older APK and keeps the room of what it takes out.
    local apk="$REPO_ROOT/$ANDROID_APK"
    rm -f "$apk"
    (cd "$gradle" && ./gradlew --console=plain -q assembleDebug)
    python3 "$licences" check android "$apk"
    # Which engine the APK has, by what its own app library asks for.
    local engine=fake asked=fake asks readelf=("$ANDROID_NDK_HOME"/toolchains/llvm/prebuilt/*/bin/llvm-readelf)
    [[ -z "$gstreamer" ]] || asked=real
    unzip -p "$apk" lib/arm64-v8a/libphoton_android.so >"$gradle/app/build/photon-in-apk.so"
    asks="$("${readelf[0]}" -d "$gradle/app/build/photon-in-apk.so")"
    rm "$gradle/app/build/photon-in-apk.so"
    [[ "$asks" != *"[libgstreamer_android.so]"* ]] || engine=real
    if [[ "$engine" != "$asked" ]]; then
        echo "photon-build.sh: the APK's libphoton_android.so has the $engine engine, and this build" >&2
        echo "  asked for the $asked one: $apk" >&2
        exit 1
    fi
    echo "==> the APK has the $engine engine"
    if [[ -n "$gstreamer" ]]; then
        # The licence check compares it with the library that was built (#374).
        unzip -p "$apk" lib/arm64-v8a/libgstreamer_android.so | cmp - "$gstreamer" || {
            echo "photon-build.sh: the APK's libgstreamer_android.so is not the one named" >&2
            exit 1
        }
        echo "==> WARNING: this APK has GStreamer in it. It must not leave this machine before the" >&2
        echo "    licence check has passed on this very file (#374)" >&2
    fi
    echo "==> built: $apk ($(du -h "$apk" | cut -f1 | tr -d ' '))"
    [[ "$install" == 1 ]] || return 0
    local adb=("$ANDROID_HOME/platform-tools/adb" -s "$serial") extras=()
    "${adb[@]}" install -r "$apk"
    [[ -n "$seed" ]] && extras+=(--es photon.seed "$seed")
    if [[ -n "$probe" ]]; then
        echo "==> WARNING: launching the video probe, not the app" >&2
        extras+=(--es photon.video_probe "$probe")
    fi
    if [[ "$fake" == 1 ]]; then
        "${adb[@]}" reverse "tcp:$port" "tcp:$port" >/dev/null
        extras+=(--es photon.fake_engine 1)
    fi
    # -S: a running Photon is stopped first, so the new build (and the seed) is what starts.
    # As the launcher starts it: the app reads the extras from no other intent.
    "${adb[@]}" shell am start -S -W -a android.intent.action.MAIN \
        -c android.intent.category.LAUNCHER -n dev.accreleus.photon.debug/dev.gpui.mobile.GpuiActivity \
        ${extras[@]+"${extras[@]}"}
    echo "==> installed and launched on $serial"
    [[ "$fake" == 1 ]] || return 0
    echo "==> server address to type: https://127.0.0.1:$port"
    echo "    sign in: player@fake-quasar.example / fake-password (fake-quasar's test account)"
    echo "    trust the certificate only if its fingerprint is the one fake-quasar printed"
    (: <"/dev/tcp/127.0.0.1/$port") 2>/dev/null \
        || echo "    nothing listens on 127.0.0.1:$port yet: scripts/dev/fake-catalogue.sh --port $port"
}

case "${1:-}" in
    doctor) shift; doctor "$@" ;;
    macos) shift; build_macos "$@" ;;
    linux) shift; build_linux "$@" ;;
    tvos | ios) build_mobile "$@" ;;
    android) shift; build_android "$@" ;;
    -h | --help | help) usage 0 ;;
    *) usage ;;
esac
