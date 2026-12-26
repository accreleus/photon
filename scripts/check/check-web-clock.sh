#!/usr/bin/env bash
# scripts/check/check-web-clock.sh — no std clock in what `/play` is built from.
#
#   scripts/check/check-web-clock.sh [<folder>...]
#
# On wasm32-unknown-unknown `std::time::Instant::now()` and `SystemTime::now()` compile, pass clippy
# and panic when they are called ("time not implemented on this platform"). So core and the shell
# take their clock from `quasar_client_core::timing` (in core: `crate::timing`), and the crates
# from elsewhere from `web_time`. Both are std's own clock on every other platform. `Duration` is only a
# length of time and may be std's.
#
# Looked at: core, the shell, its browser shell, the toolkit and the browser's threads; or, with
# arguments, only the folders given. The browser's backends are in Photon's fork of gpui, which only
# cargo has: `check-photon-web-fork.sh` gives their folders. A folder without a Rust file fails.
# Not looked at: `core/src/timing.rs`, where the clock is chosen, and the shell's backends for other
# platforms.
# A line that has to name std's clock says why, with `// std-clock: <why>`.
#
# Line by line, in names and in imports, also nested ones (`use std::{rc::Rc, time::Instant}`). Not
# seen: `use std::time as clock`, `use std::time::*` and `use std::time::{self, …}`, whatever is
# taken through them later. Needs no Cargo and no toolchain.
set -euo pipefail

cd "$(dirname "${BASH_SOURCE[0]}")/../.."

SOURCES=("$@")
[[ $# != 0 ]] || SOURCES=(core/src shells/photon/src shells/photon-web/src
    third_party/gpui_ui_kit/src third_party/wasm_thread/src)
for folder in "${SOURCES[@]}"; do
    [[ -d "$folder" && -n "$(find "$folder" -name '*.rs' -print)" ]] || {
        echo "check-web-clock: no Rust file in $folder" >&2
        exit 1
    }
done

# Also a bare `use std::time;` or a `use std::time::{` that wraps onto the next lines; and `time::`
# on its own, inside `use std::{…}` or behind such an import (not `web_time::`, `tokio::time::`).
named='std::time::(\{[^}]*\b(Instant|SystemTime)\b|Instant|SystemTime)|use std::time(;|::\{[^}]*$)'
named+='|(^|[^_:[:alnum:]])time::(\{[^}]*\b(Instant|SystemTime)\b|Instant\b|SystemTime\b)'
found=$(grep -rnE --include='*.rs' "$named" "${SOURCES[@]}" || [[ $? == 1 ]])
# Without comments, the lines that say why, and what no browser build has.
found=$(grep -vE '^[^:]+:[0-9]+:[[:space:]]*//|// std-clock:|^core/src/timing\.rs:|^shells/photon/src/platform/(macos|linux|apple_mobile|android)/' \
    <<<"$found" || [[ $? == 1 ]])
if [[ -n "$found" ]]; then
    echo "$found" >&2
    echo "check-web-clock: std's clock panics in a browser: use core's timing, or web_time in the crates from elsewhere" >&2
    exit 1
fi
echo "web clock: ok"
