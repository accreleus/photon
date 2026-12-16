#!/usr/bin/env bash
# scripts/check/check-core-wasm.sh — `core` for the browser (wasm32-unknown-unknown, #23).
#
#   scripts/check/check-core-wasm.sh
#
# The browser build (`shells/photon-web`) links core, so core stays wasm-clean:
#   1. clippy -D warnings for wasm32-unknown-unknown, no default features, then with `artwork`
#      (the features the browser build uses; `web-threads` needs a build with atomics and is
#      checked by `scripts/web/build-play.sh`)
#   2. no `std::time::Instant` / `SystemTime` in `core/src` outside `core/src/timing.rs`: std's clock panics
#      in a browser, so core takes its clock from `crate::timing`. A file that must speak std's
#      type (file modification times) says so on the line with `// std-clock: <why>`.
#   3. no std `Mutex` / `RwLock` in browser-built code outside `core/src/sync.rs`: a contended
#      std lock traps on the browser's page thread, so core and the shell take their locks from
#      `core::sync` (the native-only media, WebTransport and platform backends are exempt).
#      Line-based: a `use std::sync::{` list wrapped over lines is not seen. The `web-threads`
#      wrapper itself is compiled by `scripts/check/check-photon-web.sh`.
#   4. the shell's model and screens (`shells/photon`, stub platform, with `fixtures`) for the
#      same target: clippy -D warnings, as the browser build links them
#
# Needs the `wasm32-unknown-unknown` target for the pinned toolchain:
#   rustup target add wasm32-unknown-unknown --toolchain 1.100.0
set -euo pipefail

: "${CARGO_INCREMENTAL:=0}"
export CARGO_INCREMENTAL

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
TOOLCHAIN="${PHOTON_RUST_TOOLCHAIN:-1.100.0}"

echo "==> [core-wasm 1] clippy, wasm32-unknown-unknown"
(cd "$REPO_ROOT/core" &&
    cargo +"$TOOLCHAIN" clippy --locked --target wasm32-unknown-unknown --no-default-features --lib -- -D warnings &&
    cargo +"$TOOLCHAIN" clippy --locked --target wasm32-unknown-unknown --no-default-features --features artwork --lib -- -D warnings)

echo "==> [core-wasm 2] std's clock only through crate::timing"
# Also a bare `use std::time;` or a `use std::time::{` that wraps onto the next lines.
if hits=$(grep -rnE 'std::time::(\{[^}]*\b(Instant|SystemTime)\b|Instant|SystemTime)|use std::time(;|::\{[^}]*$)' "$REPO_ROOT/core/src" \
    | grep -v '^[^:]*core/src/timing.rs:' | grep -v '// std-clock:'); then
    echo "$hits" >&2
    echo "std::time::Instant/SystemTime outside core/src/timing.rs (use crate::timing)" >&2
    exit 1
fi
echo "==> [core-wasm 3] locks only through core::sync"
if hits=$(grep -rnE 'std::sync::(\{[^}]*\b(Mutex|RwLock)\b|Mutex\b|RwLock\b)' "$REPO_ROOT/core/src" "$REPO_ROOT/shells/photon/src" \
    | grep -vE '/core/src/(sync\.rs|media_gstreamer/|webtransport/|media_shared/|media_candidate/)' \
    | grep -vE '/shells/photon/src/platform/(macos|linux|apple_mobile)/'); then
    echo "$hits" >&2
    echo "std::sync::Mutex/RwLock in browser-built code (use core::sync)" >&2
    exit 1
fi

echo "==> [core-wasm 4] shells/photon (stub platform), wasm32-unknown-unknown"
(cd "$REPO_ROOT/shells/photon" &&
    cargo +"$TOOLCHAIN" clippy --locked --target wasm32-unknown-unknown --no-default-features \
        --features platform-stub,fixtures --lib -- -D warnings)
echo "core-wasm: ok"
