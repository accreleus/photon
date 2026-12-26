#!/usr/bin/env bash
# scripts/release/third-party-notices.sh — write THIRD-PARTY-NOTICES.txt for Photon's shipped
# artifacts (the macOS app, the Flatpak, and the /play browser bundle).
#
#   scripts/release/third-party-notices.sh <output-file>
#   scripts/release/third-party-notices.sh --web <output-file>
#   scripts/release/third-party-notices.sh --gst-plugin-rtp <gst-plugins-rs source> <output-file>
#   scripts/release/third-party-notices.sh --gst-plugin-rtp-macos <gst-plugins-rs archive> <output-file>
#
# MIT, Apache-2.0, BSD and ISC all require a binary distribution to carry each dependency's
# copyright notice and licence text. This collects them for every crate compiled into the GPUI
# shell (shells/photon, default features, the release targets in packaging/licenses/about.toml)
# — or, with `--web`, into shells/photon-web for wasm32-unknown-unknown — with cargo-about, and
# fails when a crate's licence is not on the accepted list there, so a GPL-only crate entering the
# graph stops a release build instead of shipping. `--fail` also refuses a crate that declares no
# licence and carries no licence file, which cargo-about would otherwise only warn about.
#
# With `--gst-plugin-rtp` it does the same for the GStreamer plugin with the AV1 RTP depayloader, whose
# library contains the crates it depends on, built alone from that source tree (the Flatpak).
#
# With `--gst-plugin-rtp-macos` it writes the file that is committed for the macOS app,
# packaging/licenses/gstreamer-macos/THIRD-PARTY-NOTICES-gst-plugin-rtp.txt, from the archive the locked
# `gstreamer` formula builds (its row is in texts.tsv there). Homebrew builds all plugins in one Cargo
# run, which unites their features: tokio's `net` for one plugin puts mio into this one. cargo-about
# cannot be told that, so the crates of the united tree become direct dependencies in the unpacked
# copy. scripts/release/runtime_notices.py compares the result with what the shipped library names.
#
# Native components are not Rust crates and have their own records: the macOS GStreamer runtime
# (docs/licenses/gstreamer-macos.md, and the SBOM and licence texts staged beside it) and the
# bundled fonts (docs/licenses/fonts.md). The Flatpak takes GStreamer from the freedesktop runtime
# and redistributes none of it.
#
# Needs cargo-about >= 0.9 with its CLI: `cargo install cargo-about --locked --features cli`.
set -euo pipefail

MODE=native
if [[ $# -eq 2 && "$1" == "--web" ]]; then
    MODE=web
    OUT="$2"
elif [[ $# -eq 3 && ( "$1" == "--gst-plugin-rtp" || "$1" == "--gst-plugin-rtp-macos" ) ]]; then
    MODE="${1#--}"
    PLUGIN_SOURCE="$2"
    OUT="$3"
elif [[ $# -eq 1 && "$1" != -* ]]; then
    OUT="$1"
else
    echo "usage: $0 [--web | --gst-plugin-rtp <gst-plugins-rs source>" \
        "| --gst-plugin-rtp-macos <gst-plugins-rs archive>] <output-file>" >&2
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
unpacked=""
trap 'rm -f "$body" "$assembled"; [[ -z "$unpacked" ]] || rm -rf "$unpacked"' EXIT

PLUGIN_TARGET=x86_64-unknown-linux-gnu
if [[ "$MODE" == gst-plugin-rtp-macos ]]; then
    PLUGIN_TARGET=aarch64-apple-darwin
    # The toolchain Homebrew built the plugin with, whose standard library is inside it. The commit is
    # in the library's strings (/rustc/<commit>/), and check-macos-bundle-licences.sh compares it.
    PLUGIN_RUST=1.100.1
    PLUGIN_RUST_COMMIT=20ddd01716a87c0fcf06ae4752d85a4abc15bcdf
    IFS=$'\t' read -r plugin_version plugin_url plugin_sha < <(awk -F '\t' \
        '$1 == "gst-plugin-rtp" { print $2 "\t" $6 "\t" $7; exit }' "$CONFIG_DIR/gstreamer-macos/texts.tsv")
    if [[ "$(shasum -a 256 "$PLUGIN_SOURCE" | awk '{print $1}')" != "$plugin_sha" ]]; then
        echo "ERROR: $PLUGIN_SOURCE is not $plugin_url (SHA-256 $plugin_sha)" >&2
        exit 1
    fi
    unpacked="$(mktemp -d)"
    tar -xf "$PLUGIN_SOURCE" -C "$unpacked" --strip-components 1
    PLUGIN_SOURCE="$unpacked"
    plugin_tree="$unpacked/united-tree.txt"
    (cd "$PLUGIN_SOURCE" && cargo tree --locked --workspace -e normal --target "$PLUGIN_TARGET" \
        --prefix depth --format ' {p}') >"$plugin_tree"
    python3 "$REPO_ROOT/scripts/release/runtime_notices.py" unite \
        "$plugin_tree" "$PLUGIN_SOURCE/net/rtp/Cargo.toml"
    (cd "$PLUGIN_SOURCE" && cargo metadata --format-version 1 >/dev/null) # writes them to Cargo.lock
fi

if [[ "$MODE" == web ]]; then
    (cd "$REPO_ROOT/shells/photon-web" \
        && cargo about generate --locked --fail \
            --target wasm32-unknown-unknown \
            -c "$CONFIG_DIR/about.toml" "$CONFIG_DIR/about.hbs" -o "$body")
elif [[ "$MODE" == gst-plugin-rtp* ]]; then
    cargo about generate --locked --fail --manifest-path "$PLUGIN_SOURCE/net/rtp/Cargo.toml" \
        --target "$PLUGIN_TARGET" \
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
# uses, and there must be some for exactly that version.
linked=()
root_crate=quasar-client-core
[[ "$MODE" == gst-plugin-rtp* ]] && root_crate=gst-plugin-rtp
if [[ "$MODE" == native || "$MODE" == web ]]; then
    build_script="$REPO_ROOT/scripts/build/photon-macos-app.sh"
    [[ "$MODE" == web ]] && build_script="$REPO_ROOT/scripts/web/build-play.sh"
    # shellcheck disable=SC2016 # sed looks for this text, ${...} included; nothing is to expand here.
    toolchain="${PHOTON_RUST_TOOLCHAIN:-$(sed -n \
        's/^TOOLCHAIN="${PHOTON_RUST_TOOLCHAIN:-\(.*\)}"$/\1/p' "$build_script")}"
    [[ -n "$toolchain" ]] || { echo "ERROR: no toolchain found in $build_script" >&2; exit 1; }
    rust_version="$(rustc +"$toolchain" --version | awk '{print $2}')"
    linked=(--also "rust-std=$rust_version")
    [[ "$MODE" == web ]] && linked+=(--also "rust-std-wasm32=$rust_version")
elif [[ "$MODE" == gst-plugin-rtp-macos ]]; then
    linked=(--also "rust-std=$PLUGIN_RUST" --also "rust-std-deps=$PLUGIN_RUST")
fi
python3 "$REPO_ROOT/scripts/release/embedded_notices.py" \
    --root "$root_crate" --apply "$CONFIG_DIR/embedded-notices.tsv" ${linked[@]+"${linked[@]}"} "$body"
{
    # The committed macOS file is not tied to a Photon version.
    if [[ "$MODE" == gst-plugin-rtp-macos ]]; then
        echo "libgstrsrtp.dylib: third-party notices"
    else
        echo "Photon $version: third-party notices"
    fi
    echo
    if [[ "$MODE" == web ]]; then
        echo "Photon's own source is MIT licensed (its text is at the end of this file). This file"
        echo "carries the copyright notices and licence texts of the Rust crates compiled into the"
        echo "/play browser build (wasm32-unknown-unknown). The bundled fonts' SIL Open Font License"
        echo "1.1 texts are beside this file (Sora-OFL.txt, GeistMono-OFL.txt, Michroma-OFL.txt,"
        echo "IBMPlexSans-OFL.txt)."
    elif [[ "$MODE" == gst-plugin-rtp ]]; then
        echo "The Flatpak bundles gst-plugin-rtp (MPL-2.0), the GStreamer plugin with the AV1 RTP"
        echo "depayloader. This file carries the copyright notices and licence texts of the Rust crates"
        echo "compiled into its library. Where its source is: gstreamer-linux-runtime.tsv beside this"
        echo "file. Photon itself is MIT licensed (its text is at the end)."
    elif [[ "$MODE" == gst-plugin-rtp-macos ]]; then
        echo "The macOS app bundles libgstrsrtp.dylib, the GStreamer plugin gst-plugin-rtp of"
        echo "gst-plugins-rs, unmodified as Homebrew builds it. It is licensed under the Mozilla Public"
        echo "License 2.0 (gst-plugin-rtp-LICENSE-MPL-2.0 beside this file). This file carries the"
        echo "copyright notices and licence texts of the Rust crates compiled into the library. Some"
        echo "crates listed here may not be in it: the list also has what is used only to build it."
        echo
        echo "GStreamer version: $plugin_version"
        echo "Source: $plugin_url"
        echo "Source SHA-256: $plugin_sha"
        echo "Rust standard library: $PLUGIN_RUST (commit $PLUGIN_RUST_COMMIT)"
    else
        echo "Photon's own source is MIT licensed (its text is at the end of this file). This file"
        echo "carries the copyright notices and licence texts of the Rust crates compiled into Photon."
        echo "The list is for macOS and Linux together; some crates are only in one of them. Native"
        echo "components have their own records: on macOS, GStreamer-macOS.md and the GStreamer SBOM and"
        echo "licence texts beside this file; the bundled fonts in fonts.md (SIL Open Font License 1.1)."
    fi
    echo
    echo "Licences in use:"
    cat "$body"
    if [[ "$MODE" != gst-plugin-rtp-macos ]]; then
        echo
        echo "================================================================================"
        echo "Photon (MIT)"
        echo
        cat "$REPO_ROOT/LICENSE"
    fi
} >"$assembled"

CHECKER="$REPO_ROOT/scripts/release/check-third-party-notices.py"
python3 "$CHECKER" \
    --vendor-manifest "$CONFIG_DIR/vendored-notices.tsv" \
    --strip-audited "$CONFIG_DIR/no-upstream-copyright.tsv" \
    "$assembled"
# Holders that a crate of ours names in a file cargo-about did not take (#63). cargo-about has fetched
# every source this reads.
if [[ "$MODE" != gst-plugin-rtp ]]; then
    crate_dir="$REPO_ROOT/shells/photon"
    [[ "$MODE" == web ]] && crate_dir="$REPO_ROOT/shells/photon-web"
    [[ "$MODE" == gst-plugin-rtp-macos ]] && crate_dir="$PLUGIN_SOURCE/net/rtp"
    (cd "$crate_dir" && cargo metadata --locked --offline --format-version 1) \
        | python3 "$REPO_ROOT/scripts/release/notice_sweep.py" --root "$root_crate" --metadata - \
            --audited "$CONFIG_DIR/no-upstream-copyright.tsv" \
            --vendored "$CONFIG_DIR/vendored-notices.tsv" "$assembled"
fi
python3 "$CHECKER" "$assembled"
if [[ "$MODE" == gst-plugin-rtp-macos ]]; then
    python3 "$REPO_ROOT/scripts/release/runtime_notices.py" check-tree "$plugin_tree" "$assembled"
    echo "==> SHA-256 for packaging/licenses/gstreamer-macos/texts.tsv: $(shasum -a 256 "$assembled" | awk '{print $1}')"
fi

chmod 644 "$assembled"
mv "$assembled" "$OUT"
echo "==> third-party notices: $OUT ($(grep -c '^  - ' "$OUT") crate entries)"
