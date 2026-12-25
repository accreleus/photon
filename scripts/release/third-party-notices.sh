#!/usr/bin/env bash
# scripts/release/third-party-notices.sh — write THIRD-PARTY-NOTICES.txt for Photon's shipped
# artifacts (the macOS app, the Flatpak, and the /play browser bundle), and for the Android build.
#
#   scripts/release/third-party-notices.sh <output-file>
#   scripts/release/third-party-notices.sh --web <output-file>
#   scripts/release/third-party-notices.sh --android <output-file>
#   scripts/release/third-party-notices.sh --gst-plugin-rtp <gst-plugins-rs source> <output-file>
#
# MIT, Apache-2.0, BSD and ISC all require a binary distribution to carry each dependency's
# copyright notice and licence text. This collects them for every crate compiled into the GPUI
# shell (shells/photon, default features, the release targets in packaging/licenses/about.toml)
# — or, with `--web`, into shells/photon-web for wasm32-unknown-unknown, or, with `--android`, into
# shells/photon/android for aarch64-linux-android — with cargo-about, and fails when a crate's
# licence is not on the accepted list there, so a GPL-only crate entering the graph stops a release
# build instead of shipping. `--fail` also refuses a crate that declares no licence and carries no
# licence file, which cargo-about would otherwise only warn about.
#
# With `--gst-plugin-rtp` it does the same for the GStreamer plugin the Flatpak builds from that source
# tree (its AV1 RTP depayloader), whose library contains the crates it depends on, and adds the notices of
# the Rust standard library, which is in the app too (packaging/licenses/gstreamer-linux/RUST-STD-NOTICES.txt).
# They are for one compiler: scripts/release/check-flatpak-runtime.sh compares them with the built library.
#
# Native components are not Rust crates and have their own records: the macOS GStreamer runtime
# (docs/licenses/gstreamer-macos.md, and the SBOM and licence texts staged beside it) and the
# bundled fonts (docs/licenses/fonts.md), and the Flatpak's GStreamer and libnice
# (docs/licenses/gstreamer-linux.md).
#
# The Android target is named here and not in about.toml's `targets`, so the native output does not
# list Android-only crates. The Rust standard library links the NDK's libunwind into that build: a native
# component, and not in this file.
#
# Needs cargo-about >= 0.9 with its CLI: `cargo install cargo-about --locked --features cli`.
set -euo pipefail

MODE=native
if [[ $# -eq 2 && "$1" == "--web" ]]; then
    MODE=web
    OUT="$2"
elif [[ $# -eq 2 && "$1" == "--android" ]]; then
    MODE=android
    OUT="$2"
elif [[ $# -eq 3 && "$1" == "--gst-plugin-rtp" ]]; then
    MODE=gst-plugin-rtp
    PLUGIN_MANIFEST="$2/net/rtp/Cargo.toml"
    OUT="$3"
    [[ -f "$PLUGIN_MANIFEST" ]] || { echo "ERROR: no $PLUGIN_MANIFEST" >&2; exit 1; }
elif [[ $# -eq 1 && "$1" != -* ]]; then
    OUT="$1"
else
    echo "usage: $0 [--web | --android | --gst-plugin-rtp <gst-plugins-rs source>] <output-file>" >&2
    exit 2
fi

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
CONFIG_DIR="$REPO_ROOT/packaging/licenses"

if ! cargo about --version >/dev/null 2>&1; then
    echo "ERROR: cargo-about is required for release notices" >&2
    echo "       install: cargo install cargo-about --locked --features cli" >&2
    exit 1
fi

mkdir -p "$(dirname "$OUT")"
body="$(mktemp)"
assembled="$(mktemp)"
trap 'rm -f "$body" "$assembled"' EXIT

if [[ "$MODE" == web ]]; then
    (cd "$REPO_ROOT/shells/photon-web" \
        && cargo about generate --locked --fail \
            --target wasm32-unknown-unknown \
            -c "$CONFIG_DIR/about.toml" "$CONFIG_DIR/about.hbs" -o "$body")
elif [[ "$MODE" == android ]]; then
    (cd "$REPO_ROOT/shells/photon/android" \
        && cargo about generate --locked --fail \
            --target aarch64-linux-android \
            -c "$CONFIG_DIR/about.toml" "$CONFIG_DIR/about.hbs" -o "$body")
elif [[ "$MODE" == gst-plugin-rtp ]]; then
    cargo about generate --locked --fail --manifest-path "$PLUGIN_MANIFEST" \
        --target x86_64-unknown-linux-gnu \
        -c "$CONFIG_DIR/about.toml" "$CONFIG_DIR/about.hbs" -o "$body"
else
    (cd "$REPO_ROOT/shells/photon" \
        && cargo about generate --locked --fail \
            -c "$CONFIG_DIR/about.toml" "$CONFIG_DIR/about.hbs" -o "$body")
fi

version="$(sed -n 's/^version = "\(.*\)"/\1/p' "$REPO_ROOT/core/Cargo.toml" | head -1)"
# Notices that a crate's own licence file leaves out: Zed's copyright line, and code of other projects
# inside a crate (#63). Stops here when one is missing. The Rust standard library is linked in too and
# is no crate: its notices are for the version of the toolchain that the build script of this output
# uses, and there must be some for exactly that version. A crate from git must be at the commit that the
# rows were compared with: its version does not change with every commit. That and the list's root crate
# are Photon's own: the Flatpak's Rust plugin has a root of its own, and its lock file is part of the
# source that gstreamer-linux-runtime.tsv pins by commit.
linked=()
crate_dir="$REPO_ROOT/shells/photon"
[[ "$MODE" == web ]] && crate_dir="$REPO_ROOT/shells/photon-web"
if [[ "$MODE" == android ]]; then
    # This build script takes no other toolchain from the environment.
    build_script="$REPO_ROOT/scripts/build/photon-build.sh"
    toolchain="$(sed -n 's/^TOOLCHAIN=\([0-9][0-9.]*\)$/\1/p' "$build_script")"
elif [[ "$MODE" != gst-plugin-rtp ]]; then
    build_script="$REPO_ROOT/scripts/build/photon-macos-app.sh"
    [[ "$MODE" == web ]] && build_script="$REPO_ROOT/scripts/web/build-play.sh"
    # shellcheck disable=SC2016 # sed looks for this text, ${...} included; nothing is to expand here.
    toolchain="${PHOTON_RUST_TOOLCHAIN:-$(sed -n \
        's/^TOOLCHAIN="${PHOTON_RUST_TOOLCHAIN:-\(.*\)}"$/\1/p' "$build_script")}"
fi
if [[ "$MODE" != gst-plugin-rtp ]]; then
    [[ -n "$toolchain" ]] || { echo "ERROR: no toolchain found in $build_script" >&2; exit 1; }
    rust_version="$(rustc +"$toolchain" --version | awk '{print $2}')"
    linked=(--also "rust-std=$rust_version")
    [[ "$MODE" == web ]] && linked+=(--also "rust-std-wasm32=$rust_version")
fi
list_of=(--lock "$crate_dir/Cargo.lock")
[[ "$MODE" == gst-plugin-rtp ]] && list_of=(--root gst-plugin-rtp)
python3 "$REPO_ROOT/scripts/release/embedded_notices.py" \
    --apply "$CONFIG_DIR/embedded-notices.tsv" "${list_of[@]}" \
    ${linked[@]+"${linked[@]}"} "$body"
{
    echo "Photon $version: third-party notices"
    echo
    if [[ "$MODE" == web ]]; then
        echo "Photon's own source is MIT licensed (its text is at the end of this file). This file"
        echo "carries the copyright notices and licence texts of the Rust crates compiled into the"
        echo "/play browser build (wasm32-unknown-unknown). The bundled fonts' SIL Open Font License"
        echo "1.1 texts are beside this file (Sora-OFL.txt, GeistMono-OFL.txt, Michroma-OFL.txt,"
        echo "IBMPlexSans-OFL.txt)."
    elif [[ "$MODE" == android ]]; then
        echo "Photon's own source is MIT licensed (its text is at the end of this file). This file"
        echo "carries the copyright notices and licence texts of the Rust crates compiled into the"
        echo "Android build (aarch64-linux-android). The bundled fonts have their own record in"
        echo "fonts.md (SIL Open Font License 1.1)."
    elif [[ "$MODE" == gst-plugin-rtp ]]; then
        echo "The Flatpak bundles gst-plugin-rtp (MPL-2.0), the GStreamer plugin with the AV1 RTP"
        echo "depayloader. This file carries the copyright notices and licence texts of the Rust crates"
        echo "compiled into its library, and then those of the Rust standard library, which is in the"
        echo "plugin and in the app. Where the plugin's source is: gstreamer-linux-runtime.tsv beside"
        echo "this file. Photon itself is MIT licensed (its text follows those of the crates)."
    else
        echo "Photon's own source is MIT licensed (its text is at the end of this file). This file"
        echo "carries the copyright notices and licence texts of the Rust crates compiled into this"
        echo "build. Native components have their own records: on macOS, GStreamer-macOS.md and the"
        echo "GStreamer SBOM and licence texts beside this file; the bundled fonts in fonts.md"
        echo "(SIL Open Font License 1.1)."
    fi
    echo
    echo "Licences in use:"
    cat "$body"
    echo
    echo "================================================================================"
    echo "Photon (MIT)"
    echo
    cat "$REPO_ROOT/LICENSE"
} >"$assembled"

CHECKER="$REPO_ROOT/scripts/release/check-third-party-notices.py"
python3 "$CHECKER" \
    --vendor-manifest "$CONFIG_DIR/vendored-notices.tsv" \
    --strip-audited "$CONFIG_DIR/no-upstream-copyright.tsv" \
    "$assembled"
# Holders that a crate of ours names in a file cargo-about did not take (#63). cargo-about has fetched
# every source this reads. Not for the Flatpak's Rust plugin, whose crates are not ours.
if [[ "$MODE" != gst-plugin-rtp ]]; then
    (cd "$crate_dir" && cargo metadata --locked --offline --format-version 1) \
        | python3 "$REPO_ROOT/scripts/release/notice_sweep.py" --metadata - \
            --audited "$CONFIG_DIR/no-upstream-copyright.tsv" \
            --vendored "$CONFIG_DIR/vendored-notices.tsv" "$assembled"
fi
python3 "$CHECKER" "$assembled"

if [[ "$MODE" == gst-plugin-rtp ]]; then
    { echo; cat "$CONFIG_DIR/gstreamer-linux/RUST-STD-NOTICES.txt"; } >>"$assembled"
fi

chmod 644 "$assembled"
mv "$assembled" "$OUT"
echo "==> third-party notices: $OUT ($(grep -c '^  - ' "$OUT") crate entries)"
