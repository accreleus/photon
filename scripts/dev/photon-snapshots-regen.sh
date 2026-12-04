#!/usr/bin/env bash
# scripts/dev/photon-snapshots-regen.sh — regenerate the committed Photon screen set.
#
#   scripts/dev/photon-snapshots-regen.sh            render into docs/evidence/gpui-screens
#   PHOTON_SNAPSHOT_BASE=origin/main scripts/dev/photon-snapshots-regen.sh
#
# Renders the committed set (`photon-snapshots`, no flag: every screen dark, the key screens
# light; README, "Screen snapshots") into a temporary directory, replaces every PNG in
# docs/evidence/gpui-screens with it (a screen no longer drawn is removed), then, for each PNG the
# base ref (PHOTON_SNAPSHOT_BASE, default origin/develop) also has, puts the base's bytes back when
# the two decode to the same pixels (within ±1 per channel for a screen that draws blurred glass,
# the renderer's glass.list: another GPU rounds the blur apart). A screen that did not change
# therefore keeps the base's bytes exactly, and the diff holds only the screens that changed.
# Commit the whole directory after.
#
# Needs: macOS with the Metal toolchain, the Rust toolchain CI pins (1.96.0, override with
# PHOTON_RUST_TOOLCHAIN), and the base ref fetched (git fetch origin).
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
SHELL_DIR="$REPO_ROOT/shells/photon"
TOOLCHAIN="${PHOTON_RUST_TOOLCHAIN:-1.96.0}"
BASE="${PHOTON_SNAPSHOT_BASE:-origin/develop}"
SET="docs/evidence/gpui-screens"

if ! git -C "$REPO_ROOT" rev-parse --verify --quiet "$BASE^{commit}" >/dev/null; then
    echo "ERROR: no base ref $BASE (git fetch origin, or set PHOTON_SNAPSHOT_BASE)" >&2
    exit 1
fi

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

(cd "$SHELL_DIR" && cargo +"$TOOLCHAIN" build --locked --features snapshots --bin photon-snapshots)
renderer="$SHELL_DIR/target/debug/photon-snapshots"
(cd "$SHELL_DIR" && "$renderer" --out "$work/new" >/dev/null)

mkdir -p "$REPO_ROOT/$SET"
find "$REPO_ROOT/$SET" -maxdepth 1 -name '*.png' -delete
cp "$work/new/"*.png "$REPO_ROOT/$SET/"

kept=0 changed=0 added=0
for png in "$REPO_ROOT/$SET/"*.png; do
    name="$(basename "$png")"
    if ! git -C "$REPO_ROOT" cat-file -e "$BASE:$SET/$name" 2>/dev/null; then
        added=$((added + 1))
        continue
    fi
    git -C "$REPO_ROOT" show "$BASE:$SET/$name" >"$work/base.png"
    if "$renderer" --same-pixels "$png" "$work/base.png" \
        || { grep -qxF "$name" "$work/new/glass.list" \
            && "$renderer" --near-pixels "$png" "$work/base.png"; }; then
        cp "$work/base.png" "$png"
        kept=$((kept + 1))
    else
        changed=$((changed + 1))
    fi
done
total="$(find "$REPO_ROOT/$SET" -maxdepth 1 -name '*.png' | wc -l | tr -d ' ')"
echo "photon-snapshots-regen: $total PNGs in $SET: $kept as $BASE (same pixels, its bytes kept), $changed changed, $added new"
