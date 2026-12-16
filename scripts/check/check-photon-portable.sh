#!/usr/bin/env bash
# scripts/check/check-photon-portable.sh — the GPUI shell (shells/photon) with the stub platform.
#
#   scripts/check/check-photon-portable.sh
#
# Builds the shared model, views and the stub backend on this Mac with the macOS backend switched
# off and the stub asked for (`--no-default-features --features platform-stub`: no objc2, AppKit,
# Metal or `gpui_macos`; README "Platform layer"), so macOS-only code cannot creep into shared
# files. The stub is opt-in: without `platform-stub` such a build is a `compile_error!`.
# `check-photon-macos.sh` runs it as a step; `.github/workflows/photon-portable.yml` runs
# `cargo check` for the real Linux target.
#
# Steps, in order (each fails the script):
#   1. clippy -D warnings, stub platform: the library and the binaries, then with `fixtures` and
#      `automation` (the fixed screen states and the automation driver are shared code too)
#   2. the library's tests with the stub platform (the chord map for every platform, the model,
#      the screens, the in-memory vault, the portable list file I/O)
#   3. no OS API outside `src/platform/` and the host binary's files: a name from the
#      macOS backend's crates, `std::os::unix`, `libc::`, `platform::macos`, `cfg(photon_macos)`,
#      or a `target_os` cfg in a shared file fails the step
#   4. no platform words in shared files' text: "this Mac" or ⌘ outside a comment or a test
#      (the device's words come from `Form`, the chord glyphs from `platform::keys`)
set -euo pipefail

# Throwaway worktrees do not need incremental caches (they roughly double a debug target dir);
# export CARGO_INCREMENTAL=1 to keep them.
: "${CARGO_INCREMENTAL:=0}"
export CARGO_INCREMENTAL

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
SHELL_DIR="$REPO_ROOT/shells/photon"
TOOLCHAIN="${PHOTON_RUST_TOOLCHAIN:-1.100.0}"

cargo_photon() { (cd "$SHELL_DIR" && cargo +"$TOOLCHAIN" "$@"); }

echo "==> [portable 1] clippy, stub platform"
cargo_photon clippy --locked --no-default-features --features platform-stub --lib --bins -- -D warnings
cargo_photon clippy --locked --no-default-features --features platform-stub,fixtures,automation \
    --lib --bins -- -D warnings

echo "==> [portable 2] library tests, stub platform"
cargo_photon test --locked --no-default-features --features platform-stub,fixtures --lib

# The files that may name the OS: the platform layer itself, the host binary's files (macOS's
# `app.rs` and `scroll_synth.rs`, Linux's `linux_app.rs`, and `main.rs`), and
# the modules compiled only with the macOS backend (`snapshot.rs`, `automation/screenshot.rs`,
# `bin/snapshots.rs`, each behind `cfg(photon_macos)`). The automation driver's transport
# (`automation/server.rs` and its tests) is a Unix socket: debug-only, and on every Unix target
# (TODO(Windows): a named pipe). `lib.rs` and `automation/mod.rs` may gate those modules on
# `cfg(photon_macos)`; nothing else may.
host_files='^(\./)?(platform/|app\.rs|linux_app\.rs|main\.rs|scroll_synth\.rs|snapshot\.rs|automation/screenshot\.rs|bin/snapshots\.rs)'
comment_line='^[^:]+:[0-9]+:[[:space:]]*//'

echo "==> [portable 3] no OS API in shared files"
shared_hits="$(cd "$SHELL_DIR/src" && grep -rnE \
    'objc2|gpui_macos|core_foundation|security_framework|dispatch2|raw_window_handle|block2::|metal::|NSView|NSWindow|NSEvent|CAMetalLayer|target_os|target_vendor|std::os::unix|libc::|platform::macos|cfg\((all\(|any\()?photon_macos' \
    --include='*.rs' . \
    | grep -vE "$host_files" \
    | grep -vE "$comment_line" \
    | grep -vE '^(\./)?automation/(server|tests)\.rs:[0-9]+:.*(std::os::unix|libc::)' \
    | grep -vE '^(\./)?(lib\.rs|automation/mod\.rs|automation/tests\.rs):[0-9]+:[[:space:]]*#\[cfg\((all\()?photon_macos' \
    || true)"
if [[ -n "$shared_hits" ]]; then
    echo "ERROR: OS APIs or target cfgs outside src/platform/ (move them behind the platform layer):" >&2
    echo "$shared_hits" >&2
    exit 1
fi
echo "    shared files name no OS API"

echo "==> [portable 4] no platform words in shared files' text"
# Each shared file up to its first `#[cfg(test)]` (a test may assert the Mac's words), without
# its comments; test-only files and the fixtures (canned macOS-form states) are skipped. A
# `Form::Mac => ` arm is the noun table itself (`device.rs`).
word_hits="$(cd "$SHELL_DIR/src" && find . -name '*.rs' \
    | grep -vE "$host_files" \
    | grep -vE '(^|/)(tests|[a-z_]+_tests)\.rs$|(^|/)fixtures(_account)?\.rs$|/model/fixture\.rs$' \
    | sort \
    | while read -r file; do
        awk -v file="$file" '
            /^[[:space:]]*#\[cfg\(test\)\]/ { exit }
            { line = $0; sub(/[[:space:]]\/\/[[:space:]].*$/, "", line) }
            line ~ /^[[:space:]]*\/\// { next }
            line ~ /Form::Mac => / { next }
            line ~ /[Tt]his Mac|⌘/ { print file ":" NR ":" $0 }
        ' "$file"
    done)"
if [[ -n "$word_hits" ]]; then
    echo "ERROR: platform words in shared text (name the device with Form, chords with platform::keys):" >&2
    echo "$word_hits" >&2
    exit 1
fi
echo "    shared files' text names no platform"

echo ""
echo "==> check-photon-portable: passed"
