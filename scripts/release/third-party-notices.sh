#!/usr/bin/env bash
# scripts/release/third-party-notices.sh — write THIRD-PARTY-NOTICES.txt for Photon's shipped
# artifacts (the macOS app, the Flatpak, and the /play browser bundle), and for the Android build.
#
#   scripts/release/third-party-notices.sh <output-file>               the macOS app
#   scripts/release/third-party-notices.sh --flatpak <output-file>     the app in the Flatpak
#   scripts/release/third-party-notices.sh --web <output-file>
#   scripts/release/third-party-notices.sh --android <output-file>
#   scripts/release/third-party-notices.sh --gst-plugin-rtp <gst-plugins-rs source> <output-file>
#   scripts/release/third-party-notices.sh --gst-plugin-rtp-macos <gst-plugins-rs archive> <output-file>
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
# tree (its AV1 RTP depayloader), whose library contains the crates it depends on.
#
# With `--gst-plugin-rtp-macos` it writes the list that is committed for the same plugin in the macOS app,
# packaging/licenses/gstreamer-macos/THIRD-PARTY-NOTICES-gst-plugin-rtp.txt, from the archive that the locked
# `gstreamer` formula builds (its row is in texts.tsv there). Homebrew builds all plugins in one Cargo run,
# which unites their features: tokio's `net` for one plugin puts mio into this one. cargo-about cannot be
# told that, so the crates of the united tree become direct dependencies in the unpacked copy. This list has
# no standard library: runtime_notices.py adds that of the compiler that the bundled library names.
#
# Every other output also contains the standard library of the Rust that built it, so its file names that version
# and carries its notices, from one record (docs/licenses/rust-standard-library.md). Where the version is
# from: the script that builds the output, or for the Flatpak, whose compiler is not the pinned one, the
# compiler in the SDK (`photon-flatpak.sh rust`). Without a record for exactly that compiler this stops.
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
elif [[ $# -eq 2 && "$1" == "--flatpak" ]]; then
    MODE=flatpak
    OUT="$2"
elif [[ $# -eq 3 && "$1" == "--gst-plugin-rtp" ]]; then
    MODE=gst-plugin-rtp
    PLUGIN_MANIFEST="$2/net/rtp/Cargo.toml"
    OUT="$3"
    [[ -f "$PLUGIN_MANIFEST" ]] || { echo "ERROR: no $PLUGIN_MANIFEST" >&2; exit 1; }
elif [[ $# -eq 3 && "$1" == "--gst-plugin-rtp-macos" ]]; then
    MODE=gst-plugin-rtp-macos
    PLUGIN_ARCHIVE="$2"
    OUT="$3"
    [[ -f "$PLUGIN_ARCHIVE" ]] || { echo "ERROR: no $PLUGIN_ARCHIVE" >&2; exit 1; }
elif [[ $# -eq 1 && "$1" != -* ]]; then
    OUT="$1"
else
    echo "usage: $0 [--flatpak | --web | --android | --gst-plugin-rtp <gst-plugins-rs source>" \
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

# The compiler of this output, and first of all, because the rest takes minutes. Never another one's
# version in its place: the notices would describe a standard library that is not in the output.
compiler="" toolchain="" build_script=""
case "$MODE" in
    flatpak | gst-plugin-rtp)
        compiler="$(bash "$REPO_ROOT/packaging/flatpak/photon-flatpak.sh" rust)"
        ;;
    gst-plugin-rtp-macos) ;; # not built here; the bundled library names its compiler
    android)
        # This build script takes no other toolchain from the environment.
        build_script="$REPO_ROOT/scripts/build/photon-build.sh"
        toolchain="$(sed -n 's/^TOOLCHAIN=\([0-9][0-9.]*\)$/\1/p' "$build_script")"
        ;;
    *)
        build_script="$REPO_ROOT/scripts/build/photon-macos-app.sh"
        [[ "$MODE" == web ]] && build_script="$REPO_ROOT/scripts/web/build-play.sh"
        # shellcheck disable=SC2016 # sed looks for this text, ${...} included; nothing is to expand here.
        toolchain="${PHOTON_RUST_TOOLCHAIN:-$(sed -n \
            's/^TOOLCHAIN="${PHOTON_RUST_TOOLCHAIN:-\(.*\)}"$/\1/p' "$build_script")}"
        ;;
esac
crate_dir="$REPO_ROOT/shells/photon"
rows=()
if [[ "$MODE" == web ]]; then
    crate_dir="$REPO_ROOT/shells/photon-web"
    rows=(rust-std-wasm32) # besides rust-std, which every output needs
fi
if [[ -n "$build_script" ]]; then
    [[ -n "$toolchain" ]] || { echo "ERROR: no toolchain found in $build_script" >&2; exit 1; }
    # cargo takes a compiler that RUSTC, CARGO_BUILD_RUSTC or a config file names before the toolchain's, so
    # the build would not have this one's standard library. RUSTC_WRAPPER is no reason to stop: a cache such
    # as sccache runs the same compiler. The Flatpak is built in a sandbox, without this environment.
    python3 "$REPO_ROOT/scripts/release/rust_std.py" cargo "$crate_dir"
    compiler="$(rustc +"$toolchain" -vV)"
fi
linked=()
if [[ "$MODE" != gst-plugin-rtp-macos ]]; then
    rust_std="$(python3 "$REPO_ROOT/scripts/release/rust_std.py" named ${rows[@]+"${rows[@]}"} <<<"$compiler")"
    rust_version="$(awk '{ print $4 }' <<<"$rust_std")"
    linked=(--also "rust-std=$rust_version")
fi

mkdir -p "$(dirname "$OUT")"
body="$(mktemp)"
assembled="$(mktemp)"
unpacked=""
trap 'rm -f "$body" "$assembled"; [[ -z "$unpacked" ]] || rm -rf "$unpacked"' EXIT

if [[ "$MODE" == gst-plugin-rtp-macos ]]; then
    IFS=$'\t' read -r plugin_version plugin_url plugin_sha < <(awk -F '\t' \
        '$1 == "gst-plugin-rtp" { print $2 "\t" $6 "\t" $7; exit }' "$CONFIG_DIR/gstreamer-macos/texts.tsv")
    if [[ "$(shasum -a 256 "$PLUGIN_ARCHIVE" | awk '{print $1}')" != "$plugin_sha" ]]; then
        echo "ERROR: $PLUGIN_ARCHIVE is not $plugin_url (SHA-256 $plugin_sha)" >&2
        exit 1
    fi
    unpacked="$(mktemp -d)"
    tar -xf "$PLUGIN_ARCHIVE" -C "$unpacked" --strip-components 1
    crate_dir="$unpacked/net/rtp"
    plugin_tree="$unpacked/united-tree.txt"
    (cd "$unpacked" && cargo tree --locked --workspace -e normal --target aarch64-apple-darwin \
        --prefix depth --format ' {p}') >"$plugin_tree"
    python3 "$REPO_ROOT/scripts/release/runtime_notices.py" unite "$plugin_tree" "$crate_dir/Cargo.toml"
    (cd "$unpacked" && cargo metadata --format-version 1 >/dev/null) # writes them to Cargo.lock
fi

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
elif [[ "$MODE" == gst-plugin-rtp-macos ]]; then
    cargo about generate --locked --fail --manifest-path "$crate_dir/Cargo.toml" \
        --target aarch64-apple-darwin \
        -c "$CONFIG_DIR/about.toml" "$CONFIG_DIR/about.hbs" -o "$body"
else
    (cd "$REPO_ROOT/shells/photon" \
        && cargo about generate --locked --fail \
            -c "$CONFIG_DIR/about.toml" "$CONFIG_DIR/about.hbs" -o "$body")
fi

version="$(sed -n 's/^version = "\(.*\)"/\1/p' "$REPO_ROOT/core/Cargo.toml" | head -1)"
# Notices that a crate's own licence file leaves out: Zed's copyright line, and code of other projects
# inside a crate (#63). Stops here when one is missing. The Rust standard library is linked in too and
# is no crate, so it is named here. A crate from git must be at the commit that the
# rows were compared with: its version does not change with every commit. That and the list's root crate
# are Photon's own: the Rust plugin has a root of its own, and its lock file is part of the source that
# gstreamer-linux-runtime.tsv pins by commit, and texts.tsv for macOS by its hash.
[[ "$MODE" == web ]] && linked+=(--also "rust-std-wasm32=$rust_version")
list_of=(--lock "$crate_dir/Cargo.lock")
root_crate=quasar-client-core
if [[ "$MODE" == gst-plugin-rtp* ]]; then
    root_crate=gst-plugin-rtp
    list_of=(--root "$root_crate")
fi
python3 "$REPO_ROOT/scripts/release/embedded_notices.py" \
    --apply "$CONFIG_DIR/embedded-notices.tsv" "${list_of[@]}" \
    ${linked[@]+"${linked[@]}"} "$body"
{
    # The list for the macOS plugin is committed, so it is not for one version of Photon.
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
    elif [[ "$MODE" == android ]]; then
        echo "Photon's own source is MIT licensed (its text is at the end of this file). This file"
        echo "carries the copyright notices and licence texts of the Rust crates compiled into the"
        echo "Android build (aarch64-linux-android). The bundled fonts have their own record in"
        echo "fonts.md (SIL Open Font License 1.1)."
    elif [[ "$MODE" == gst-plugin-rtp ]]; then
        echo "The Flatpak bundles gst-plugin-rtp (MPL-2.0), the GStreamer plugin with the AV1 RTP"
        echo "depayloader. This file carries the copyright notices and licence texts of the Rust crates"
        echo "compiled into its library. Where the plugin's source is: gstreamer-linux-runtime.tsv beside"
        echo "this file. Photon itself is MIT licensed (its text is at the end of this file)."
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
    else
        echo "Photon's own source is MIT licensed (its text is at the end of this file). This file"
        echo "carries the copyright notices and licence texts of the Rust crates compiled into Photon."
        echo "The list is for macOS and Linux together; some crates are only in one of them. Native"
        echo "components have their own records: on macOS, GStreamer-macOS.md and the GStreamer SBOM and"
        echo "licence texts beside this file; the bundled fonts in fonts.md (SIL Open Font License 1.1)."
    fi
    echo
    if [[ "$MODE" != gst-plugin-rtp-macos ]]; then
        echo "The compiler links its standard library into the build, with the crates that are inside that. Their"
        echo "notices are among those below, as rust-std. Some of what they name may not be in the build: the"
        echo "linker leaves out what is not used. Where there is a choice, all of it is used under the MIT"
        echo "licence, adler2 under 0BSD."
        echo
        echo "$rust_std"
        echo
    fi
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
# every source this reads. Not for the Flatpak's Rust plugin, whose crates are not ours.
if [[ "$MODE" != gst-plugin-rtp ]]; then
    (cd "$crate_dir" && cargo metadata --locked --offline --format-version 1) \
        | python3 "$REPO_ROOT/scripts/release/notice_sweep.py" --root "$root_crate" --metadata - \
            --audited "$CONFIG_DIR/no-upstream-copyright.tsv" \
            --vendored "$CONFIG_DIR/vendored-notices.tsv" "$assembled"
fi
python3 "$CHECKER" "$assembled"
if [[ "$MODE" == gst-plugin-rtp-macos ]]; then
    python3 "$REPO_ROOT/scripts/release/runtime_notices.py" check-tree "$plugin_tree" "$assembled"
    echo "==> SHA-256 for its row in texts.tsv: $(shasum -a 256 "$assembled" | awk '{print $1}')"
fi

chmod 644 "$assembled"
mv "$assembled" "$OUT"
echo "==> third-party notices: $OUT ($(grep -c '^  - ' "$OUT") crate entries)"
