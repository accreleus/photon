#!/usr/bin/env bash
# scripts/release/third-party-notices.sh — write THIRD-PARTY-NOTICES.txt for Photon's shipped
# binaries (the macOS app and the Flatpak).
#
#   scripts/release/third-party-notices.sh <output-file>
#
# MIT, Apache-2.0, BSD and ISC all require a binary distribution to carry each dependency's
# copyright notice and licence text. This collects them for every crate compiled into the GPUI
# shell (shells/photon, default features, the release targets in packaging/licenses/about.toml)
# with cargo-about, and fails when a crate's licence is not on the accepted list there, so a
# GPL-only crate entering the graph stops a release build instead of shipping. `--fail` also
# refuses a crate that declares no licence and carries no licence file, which cargo-about would
# otherwise only warn about.
#
# Native components are not Rust crates and have their own records: the macOS GStreamer runtime
# (docs/licenses/gstreamer-macos.md, and the SBOM and licence texts staged beside it) and the
# bundled fonts (docs/licenses/fonts.md). The Flatpak takes GStreamer from the freedesktop runtime
# and redistributes none of it.
#
# Needs cargo-about >= 0.9 with its CLI: `cargo install cargo-about --locked --features cli`.
set -euo pipefail

[[ $# -eq 1 ]] || { echo "usage: $0 <output-file>" >&2; exit 2; }
OUT="$1"
REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
CONFIG_DIR="$REPO_ROOT/packaging/licenses"

if ! cargo about --version >/dev/null 2>&1; then
    echo "ERROR: cargo-about is required for release notices" >&2
    echo "       install: cargo install cargo-about --locked --features cli" >&2
    exit 1
fi

mkdir -p "$(dirname "$OUT")"
body="$(mktemp)"
trap 'rm -f "$body"' EXIT
(cd "$REPO_ROOT/shells/photon" \
    && cargo about generate --locked --fail \
        -c "$CONFIG_DIR/about.toml" "$CONFIG_DIR/about.hbs" -o "$body")

version="$(sed -n 's/^version = "\(.*\)"/\1/p' "$REPO_ROOT/core/Cargo.toml" | head -1)"
{
    echo "Photon $version: third-party notices"
    echo
    echo "Photon's own source is MIT licensed (its text is at the end of this file). This file"
    echo "carries the copyright notices and licence texts of the Rust crates compiled into this"
    echo "build. Native components have their own records: on macOS, GStreamer-macOS.md and the"
    echo "GStreamer SBOM and licence texts beside this file; the bundled fonts in fonts.md"
    echo "(SIL Open Font License 1.1)."
    echo
    echo "Licences in use:"
    cat "$body"
    echo
    echo "================================================================================"
    echo "Photon (MIT)"
    echo
    cat "$REPO_ROOT/LICENSE"
} >"$OUT"
echo "==> third-party notices: $OUT ($(grep -c '^  - ' "$OUT") crate entries)"
